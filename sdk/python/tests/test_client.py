"""The client against a fake supervisor that answers with the golden frames. No model, no
harness, no real supervisor."""

from __future__ import annotations

import asyncio
import json
import unittest
from typing import Any

import marion
from marion import ConnectionState
from marion._wire import Wire

from fake_supervisor import (
    CHILD,
    FAKE_NODE_TOKEN,
    FAKE_OPERATOR_KEY,
    OTHER,
    ROOT,
    TASK,
    FakeSupervisor,
    Session,
    answer,
    golden,
    retarget,
)


def child(agent_id: str = CHILD, task_id: str = TASK) -> marion.Handle:
    return marion.Handle(agent_id=agent_id, agent_type="impl", task_id=task_id, state="Running")


async def hello_node(session: Session, request: dict[str, Any]) -> None:
    await session.send(answer("hello_ok_node", request))


async def contract_ok(session: Session, request: dict[str, Any]) -> None:
    await session.send(answer("contract_ok", request))


class Hello(unittest.IsolatedAsyncioTestCase):
    async def test_the_operator_says_hello_with_its_key_and_the_protocol(self) -> None:
        async with FakeSupervisor() as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                self.assertEqual(client.principal, "operator")
                self.assertEqual(client.supervisor_protocol, marion.PROTOCOL_VERSION)
                self.assertIs(client.wire.state, ConnectionState.READY)
            self.assertIs(client.wire.state, ConnectionState.CLOSED)
        (hello,) = fake.of("session/hello")
        self.assertEqual(hello["params"], golden("hello_request_operator")["params"])

    async def test_a_node_says_hello_with_its_own_token(self) -> None:
        async with FakeSupervisor({"session/hello": hello_node}) as fake:
            async with marion.connect(
                fake.dir,
                state_dir=fake.state,
                socket_path=fake.socket,
                agent_id=ROOT,
                token_file=fake.token_file,
            ) as client:
                self.assertEqual(client.principal, ROOT)
        (hello,) = fake.of("session/hello")
        self.assertEqual(hello["params"], golden("hello_request_node")["params"])

    async def test_a_supervisor_of_another_protocol_is_refused(self) -> None:
        async def refuse(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("hello_refused_protocol", request))

        async with FakeSupervisor({"session/hello": refuse}) as fake:
            with self.assertRaises(marion.ProtocolMismatch) as caught:
                async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket):
                    self.fail("connected")
        self.assertEqual(caught.exception.subject, "protocol")
        self.assertIn("protocol 2", caught.exception.message)

    async def test_an_answer_naming_another_protocol_is_refused(self) -> None:
        async def newer(session: Session, request: dict[str, Any]) -> None:
            frame = answer("hello_ok_operator", request)
            frame["result"]["protocol"] = marion.PROTOCOL_VERSION + 1
            await session.send(frame)

        async with FakeSupervisor({"session/hello": newer}) as fake:
            with self.assertRaises(marion.ProtocolMismatch):
                async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket):
                    self.fail("connected")

    async def test_a_refused_key_raises_refused_and_never_echoes_the_key(self) -> None:
        async def refuse(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("hello_refused_key", request))

        async with FakeSupervisor({"session/hello": refuse}) as fake:
            with self.assertRaises(marion.Refused) as caught:
                async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket):
                    self.fail("connected")
        self.assertNotIn(FAKE_OPERATOR_KEY, str(caught.exception))

    async def test_half_a_node_identity_is_refused_before_dialling(self) -> None:
        async with FakeSupervisor() as fake:
            with self.assertRaises(marion.Refused):
                async with marion.connect(
                    fake.dir, state_dir=fake.state, socket_path=fake.socket, agent_id=ROOT
                ):
                    self.fail("connected")
        self.assertEqual(fake.requests, [])


class SpawnAndWait(unittest.IsolatedAsyncioTestCase):
    async def test_a_node_spawns_a_child_and_waits_for_its_contract(self) -> None:
        async def spawn(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("spawn_ok", request))

        async def attach(session: Session, request: dict[str, Any]) -> None:
            # A live attach: the answer, then the stream until its end.
            await session.send(
                answer("attach_ok_live", request),
                golden("event_opened"),
                golden("event_exited_ok"),
            )

        handlers = {
            "session/hello": hello_node,
            "agent/spawn": spawn,
            "node/attach": attach,
            "node/get": contract_ok,
        }
        async with FakeSupervisor(handlers) as fake:
            async with marion.connect(
                fake.dir,
                state_dir=fake.state,
                socket_path=fake.socket,
                agent_id=ROOT,
                token_file=fake.token_file,
            ) as client:
                handle = await client.spawn(
                    "impl",
                    "add a flag to the CLI",
                    model="fake-model",
                    writable_scope=["src/**"],
                    verification=["make test"],
                    acceptance_criteria=["the tests pass"],
                    timeout_secs=900,
                    budget_tokens=200_000,
                )
                self.assertEqual(handle, marion.Handle(CHILD, "impl", TASK, "Running"))
                contract = await client.wait(handle)

        (spawned,) = fake.of("agent/spawn")
        sent = golden("spawn_request")["params"]
        expected = {k: v for k, v in sent.items() if v is not None}
        self.assertEqual(spawned["params"], expected)
        self.assertNotIn("repo", spawned["params"])
        (asked,) = fake.of("node/get")
        self.assertEqual(asked["params"], golden("contract_request")["params"])

        assert isinstance(contract, marion.Contract)
        self.assertTrue(contract.passed)
        self.assertEqual(contract.agent_id, CHILD)
        self.assertEqual(contract.task_id, TASK)
        self.assertEqual(contract.branch, f"marion/{TASK}")
        self.assertEqual(contract.commit, "1" * 40)
        self.assertEqual(contract.out_of_scope, ["README.md"])
        self.assertEqual(contract.changed_paths, ["src/flag.rs", "README.md"])
        self.assertEqual(contract.narrative, "added the flag and a test")
        (check,) = contract.verification
        self.assertEqual(check.argv, ["sh", "-c", "make test"])
        self.assertTrue(check.passed)
        self.assertEqual(check.stdout, "ok\n")
        assert contract.usage is not None
        self.assertEqual(contract.usage.total, 1540)

    async def test_the_operators_spawn_names_its_repository_and_no_caller(self) -> None:
        async def spawn(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("spawn_ok", request))

        async with FakeSupervisor({"agent/spawn": spawn}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                await client.spawn("impl", "do it")
                await client.spawn("impl", "do it here", isolation="shared-cwd")
        contracted, root = fake.of("agent/spawn")
        for spawned in (contracted, root):
            self.assertEqual(spawned["params"]["repo"], str(fake.dir.resolve()))
            self.assertNotIn("caller", spawned["params"])
        # A worktree and a contract unless asked otherwise; a root is asked for by saying nothing,
        # since the supervisor refuses `isolation` on one.
        self.assertEqual(contracted["params"]["isolation"], "worktree")
        self.assertNotIn("isolation", root["params"])

    async def test_a_nodes_spawn_leaves_isolation_to_the_supervisor(self) -> None:
        async def spawn(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("spawn_ok", request))

        async with FakeSupervisor({"session/hello": hello_node, "agent/spawn": spawn}) as fake:
            async with marion.connect(
                fake.dir, state_dir=fake.state, socket_path=fake.socket,
                agent_id=ROOT, token_file=fake.token_file,
            ) as client:
                await client.spawn("impl", "do it")
                await client.spawn("impl", "do it here", isolation="shared-cwd")
        default, shared = fake.of("agent/spawn")
        self.assertNotIn("isolation", default["params"])
        self.assertEqual(shared["params"]["isolation"], "shared-cwd")

    async def test_a_node_that_ended_before_the_wait_is_answered_from_its_replay(self) -> None:
        async def attach(session: Session, request: dict[str, Any]) -> None:
            # An ended node: its replayed bookend arrives before the attach's answer.
            frame = answer("attach_ok_live", request)
            frame["result"]["mode"] = {"ReplayOnly": {"records": 2}}
            await session.send(golden("event_opened"), golden("event_exited_ok"), frame)

        async with FakeSupervisor({"node/attach": attach, "node/get": contract_ok}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                contract = await client.wait(child())
        self.assertIsInstance(contract, marion.Contract)

    async def test_a_root_ends_with_its_exit_and_no_contract(self) -> None:
        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request), retarget("event_exited_ok", ROOT))

        async with FakeSupervisor({"node/attach": attach}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                ended = await client.wait(marion.Handle(ROOT, "impl", None, "Running"))
        self.assertEqual(ended, marion.RootEnded(ROOT, "Ok", marion.ProcessExit(0, None, "child exited")))
        self.assertEqual(fake.of("node/get"), [])

    async def test_an_aborted_node_raises(self) -> None:
        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request), golden("event_aborted"))

        async with FakeSupervisor({"node/attach": attach}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(marion.NodeAborted):
                    await client.wait(child())

    async def test_a_wait_that_times_out_leaves_the_node_alone(self) -> None:
        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request))

        async with FakeSupervisor({"node/attach": attach}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(asyncio.TimeoutError):
                    await client.wait(child(), timeout=0.05)
        self.assertEqual(fake.of("node/cancel"), [])

    async def test_review_spawns_with_review_of_and_waits(self) -> None:
        async def spawn(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("spawn_ok", request))

        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request), golden("event_exited_ok"))

        handlers = {
            "session/hello": hello_node,
            "agent/spawn": spawn,
            "node/attach": attach,
            "node/get": contract_ok,
        }
        async with FakeSupervisor(handlers) as fake:
            async with marion.connect(
                fake.dir,
                state_dir=fake.state,
                socket_path=fake.socket,
                agent_id=ROOT,
                token_file=fake.token_file,
            ) as client:
                await client.review(CHILD, "reviewer", model="fake-model", timeout_secs=900)
        (spawned,) = fake.of("agent/spawn")
        sent = golden("review_request")["params"]
        # The SDK leaves out what is empty; the supervisor reads an absent list as an empty one.
        self.assertEqual(spawned["params"], {k: v for k, v in sent.items() if v not in (None, [])})


class WaitAny(unittest.IsolatedAsyncioTestCase):
    async def test_the_first_node_to_end_is_returned(self) -> None:
        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request))
            if request["params"]["agent_id"] == OTHER:
                # The second-attached node ends first, then the first one.
                await session.send(golden("event_exited_other"), golden("event_exited_ok"))

        async with FakeSupervisor({"node/attach": attach, "node/get": contract_ok}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                first, _ = await client.wait_any([child(CHILD), child(OTHER)])
                self.assertEqual(first.agent_id, OTHER)
                # Both have ended now; the one read first is still first.
                again, _ = await client.wait_any([child(CHILD), child(OTHER)])
                self.assertEqual(again.agent_id, OTHER)
        # Each node is attached to once, however often it is waited on.
        self.assertEqual(len(fake.of("node/attach")), 2)

    async def test_wait_any_times_out_when_nothing_ends(self) -> None:
        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request))

        async with FakeSupervisor({"node/attach": attach}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(asyncio.TimeoutError):
                    await client.wait_any([child(CHILD), child(OTHER)], timeout=0.05)


class Acting(unittest.IsolatedAsyncioTestCase):
    async def test_cancel_and_steer_carry_the_nodes_caller(self) -> None:
        async def cancel(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("cancel_ok", request))

        async def steer(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("steer_ok", request))

        handlers = {"session/hello": hello_node, "node/cancel": cancel, "node/steer": steer}
        async with FakeSupervisor(handlers) as fake:
            async with marion.connect(
                fake.dir,
                state_dir=fake.state,
                socket_path=fake.socket,
                agent_id=ROOT,
                token_file=fake.token_file,
            ) as client:
                delivery = await client.steer(child(), "also update the docs")
                cancelled = await client.cancel(child())
        self.assertEqual(delivery, marion.Delivery("m-1", True, "at its next turn boundary", "Running"))
        self.assertEqual(cancelled, [marion.Cancelled(CHILD, False)])
        self.assertEqual(fake.of("node/cancel")[0]["params"], golden("cancel_request")["params"])
        self.assertEqual(fake.of("node/steer")[0]["params"], golden("steer_request")["params"])

    async def test_error_frames_raise_their_kinds(self) -> None:
        async def refuse(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("refused_not_below", request))

        async def not_found(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("contract_not_found", request))

        async with FakeSupervisor({"node/cancel": refuse, "node/get": not_found}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(marion.Refused) as refused:
                    await client.cancel(OTHER)
                with self.assertRaises(marion.NotFound) as missing:
                    await client.status(CHILD)
                with self.assertRaises(marion.InvalidFrame):
                    await client.wire.call("no/such-method", {})
                # The connection is still good after each.
                self.assertIs(client.wire.state, ConnectionState.READY)
        self.assertEqual(refused.exception.code, -32001)
        self.assertEqual(refused.exception.subject, "agent_id")
        self.assertEqual(missing.exception.kind, "NotFound")

    async def test_a_notification_between_request_and_answer_reaches_events_not_the_caller(self) -> None:
        async def subscribe(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("subscribe_ok", request))

        async def status(session: Session, request: dict[str, Any]) -> None:
            await session.send(golden("event_node_added"), answer("status_ok", request))

        async with FakeSupervisor({"tree/subscribe": subscribe, "node/get": status}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                stream = client.events()
                pending = asyncio.ensure_future(stream.__anext__())
                await asyncio.sleep(0.05)  # let the subscription be asked for
                row = await client.status(CHILD)
                event = await asyncio.wait_for(pending, 1)
                await stream.aclose()
        self.assertEqual(row.agent_id, CHILD)
        self.assertEqual(row.state, "Running")
        self.assertEqual(event.method, "tree/node-added")
        self.assertEqual(event.params["node"]["agent_id"], CHILD)

    async def test_list_reads_the_tree_on_a_connection_of_its_own(self) -> None:
        async def subscribe(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("subscribe_ok", request))

        async with FakeSupervisor({"tree/subscribe": subscribe}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                nodes = await client.list()
        self.assertEqual([(n.agent_id, n.state) for n in nodes], [(ROOT, "Running"), (CHILD, "Blocked")])
        self.assertEqual(len(fake.of("session/hello")), 2)


class Dropped(unittest.IsolatedAsyncioTestCase):
    async def test_a_dropped_connection_fails_the_wait_and_every_later_call(self) -> None:
        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request))
            session.drop()

        async with FakeSupervisor({"node/attach": attach}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(marion.ConnectionLost):
                    await asyncio.wait_for(client.wait(child()), 2)
                self.assertIs(client.wire.state, ConnectionState.CLOSED)
                with self.assertRaises(marion.ConnectionLost):
                    await client.status(CHILD)

    async def test_an_events_stream_ends_when_the_connection_drops(self) -> None:
        async def subscribe(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("subscribe_ok", request), golden("event_state_exited"))
            session.drop()

        async with FakeSupervisor({"tree/subscribe": subscribe}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                seen = [e.method async for e in client.events()]
        self.assertEqual(seen, ["node/state"])


class Framing(unittest.IsolatedAsyncioTestCase):
    async def test_a_line_that_is_not_json_closes_the_connection(self) -> None:
        reader = asyncio.StreamReader()
        closed: list[str] = []

        class Sink:
            def write(self, data: bytes) -> None:
                pass

            async def drain(self) -> None:
                pass

            def get_extra_info(self, name: str) -> None:
                return None

            def close(self) -> None:
                pass

            async def wait_closed(self) -> None:
                pass

        wire = Wire(reader, Sink(), lambda m, p: None, closed.append)  # type: ignore[arg-type]
        call = asyncio.ensure_future(wire.call("node/get", {"agent_id": CHILD}))
        await asyncio.sleep(0)
        reader.feed_data(b"{not json\n")
        with self.assertRaises(marion.ConnectionLost):
            await call
        self.assertIs(wire.state, ConnectionState.CLOSED)
        self.assertEqual(len(closed), 1)
        await wire.close()

    async def test_responses_are_matched_by_id_not_by_order(self) -> None:
        reader = asyncio.StreamReader()
        sent: list[dict[str, Any]] = []

        class Sink:
            def write(self, data: bytes) -> None:
                sent.append(json.loads(data))

            async def drain(self) -> None:
                pass

            def close(self) -> None:
                pass

            async def wait_closed(self) -> None:
                pass

        wire = Wire(reader, Sink(), lambda m, p: None, lambda w: None)  # type: ignore[arg-type]
        first = asyncio.ensure_future(wire.call("a/b", {}))
        second = asyncio.ensure_future(wire.call("a/b", {}))
        await asyncio.sleep(0)
        ids = [f["id"] for f in sent]
        self.assertEqual(len(set(ids)), 2)
        reader.feed_data(json.dumps({"jsonrpc": "2.0", "id": ids[1], "result": "second"}).encode() + b"\n")
        reader.feed_data(json.dumps({"jsonrpc": "2.0", "id": ids[0], "result": "first"}).encode() + b"\n")
        self.assertEqual(await first, "first")
        self.assertEqual(await second, "second")
        await wire.close()


class Secrets(unittest.TestCase):
    def test_the_key_and_token_never_appear_in_a_repr(self) -> None:
        from marion.client import _Identity, _Place
        from pathlib import Path

        for identity in (_Identity(None, FAKE_OPERATOR_KEY), _Identity(ROOT, FAKE_NODE_TOKEN)):
            place = _Place(Path("/s"), Path("/r"), identity)
            for text in (repr(identity), repr(place)):
                self.assertNotIn(FAKE_OPERATOR_KEY, text)
                self.assertNotIn(FAKE_NODE_TOKEN, text)


if __name__ == "__main__":
    unittest.main()

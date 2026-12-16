"""The client against a fake supervisor that answers with the golden frames. No model, no
harness, no real supervisor."""

from __future__ import annotations

import asyncio
import dataclasses
import json
import shutil
import socket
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


@dataclasses.dataclass
class Step:
    id: str
    after: list[str]


@dataclasses.dataclass
class Plan:
    tasks: list[Step]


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
                    budget_usd=0.2,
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

    async def test_output_sends_the_schema_and_reads_the_data_back_as_the_type(self) -> None:
        sent = golden("typed_spawn_request")["params"]

        async def spawn(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("spawn_ok", request))

        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request), golden("event_exited_ok"))

        async def typed_contract(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("typed_contract_ok", request))

        handlers = {
            "session/hello": hello_node,
            "agent/spawn": spawn,
            "node/attach": attach,
            "node/get": typed_contract,
        }
        async with FakeSupervisor(handlers) as fake:
            async with marion.connect(
                fake.dir,
                state_dir=fake.state,
                socket_path=fake.socket,
                agent_id=ROOT,
                token_file=fake.token_file,
            ) as client:
                as_dict = await client.agent(
                    "impl",
                    "plan the change as tasks",
                    model="fake-model",
                    writable_scope=["src/**"],
                    verification=["make test"],
                    acceptance_criteria=["the tests pass"],
                    timeout_secs=900,
                    budget_usd=0.2,
                    output=sent["report_schema"],
                )
                as_type = await client.agent("impl", "plan the change as tasks", output=Plan)

        first, second = fake.of("agent/spawn")
        self.assertEqual(first["params"], {k: v for k, v in sent.items() if v is not None})
        self.assertEqual(second["params"]["report_schema"]["title"], "Plan")
        assert isinstance(as_dict, marion.Contract) and isinstance(as_type, marion.Contract)
        wire = {"tasks": [{"id": "a", "after": []}, {"id": "b", "after": ["a"]}]}
        self.assertEqual(as_dict.data, wire)
        self.assertEqual(as_type.data, Plan([Step("a", []), Step("b", ["a"])]))

    async def test_an_untyped_contract_has_no_data(self) -> None:
        contract = marion.Contract.from_wire(CHILD, golden("contract_ok")["result"]["contract"])
        self.assertIsNone(contract.data)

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


def replying(name: str) -> Any:
    """A handler that answers every request with golden frame ``name``."""

    async def handler(session: Session, request: dict[str, Any]) -> None:
        await session.send(answer(name, request))

    return handler


RUN = golden("run_open_ok")["result"]["run_id"]


class Runs(unittest.IsolatedAsyncioTestCase):
    async def test_a_run_block_opens_spawns_into_and_cancels_the_run(self) -> None:
        handlers = {
            "run/open": replying("run_open_ok"),
            "agent/spawn": replying("spawn_ok"),
            "run/get": replying("run_get_ok"),
            "run/cancel": replying("run_cancel_ok"),
        }
        async with FakeSupervisor(handlers) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                async with client.run(budget_usd=2.0, timeout_secs=3600, label="fan-out") as run:
                    self.assertEqual(run.run_id, RUN)
                    self.assertEqual(fake.of("run/cancel"), [], "open while the block runs")
                    await run.spawn(
                        "impl",
                        "add a flag to the CLI",
                        model="fake-model",
                        writable_scope=["src/**"],
                        verification=["make test"],
                        acceptance_criteria=["the tests pass"],
                        timeout_secs=900,
                        budget_usd=0.2,
                        base="integration",
                    )
                    status = await run.status()
        (opened,) = fake.of("run/open")
        self.assertEqual(opened["params"], golden("run_open_request")["params"])
        (spawned,) = fake.of("agent/spawn")
        sent = golden("run_spawn_request")["params"]
        expected = {k: v for k, v in sent.items() if v is not None}
        expected["repo"] = str(fake.dir.resolve())
        self.assertEqual(spawned["params"], expected)
        (asked,) = fake.of("run/get")
        self.assertEqual(asked["params"], golden("run_get_request")["params"])
        (cancelled,) = fake.of("run/cancel")
        self.assertEqual(cancelled["params"], golden("run_cancel_request")["params"])

        self.assertEqual((status.run_id, status.state, status.label), (RUN, "open", "fan-out"))
        self.assertEqual((status.budget_usd, status.spent_usd), (2.0, 0.00154))
        self.assertEqual(status.remaining_usd, 2.0 - 0.00154)
        self.assertEqual([(n.agent_id, n.exit_status) for n in status.nodes], [(CHILD, "Ok")])
        self.assertEqual([n.run for n in status.nodes], [RUN], "a member's row names its run")

    async def test_list_runs_reads_every_run_with_its_spend(self) -> None:
        async with FakeSupervisor({"run/list": replying("run_list_ok")}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                runs = await client.list_runs()
        (asked,) = fake.of("run/list")
        self.assertEqual(asked["params"], golden("run_list_request")["params"])
        self.assertEqual(
            [(r.run_id, r.state, r.label, r.budget_usd, r.spent_usd, r.nodes) for r in runs],
            [(RUN, "open", "fan-out", 2.0, 0.00154, 1)],
        )
        self.assertEqual(runs[0].remaining_usd, 2.0 - 0.00154)
        self.assertIsInstance(runs[0], marion.RunSummary)

    async def test_a_run_block_cancels_its_run_when_the_block_raises(self) -> None:
        handlers = {"run/open": replying("run_open_ok"), "run/cancel": replying("run_cancel_ok")}
        async with FakeSupervisor(handlers) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(ZeroDivisionError):
                    async with client.run() as run:
                        1 / 0
        self.assertEqual(fake.of("run/open")[0]["params"], {})
        (cancelled,) = fake.of("run/cancel")
        self.assertEqual(cancelled["params"], {"run_id": run.run_id})

    async def test_a_run_that_already_ended_leaves_its_block_quietly(self) -> None:
        async def closed(session: Session, request: dict[str, Any]) -> None:
            frame = answer("land_refused_unverified", request)
            frame["error"]["message"] = "run is closed"
            frame["error"]["data"]["subject"] = "run_id"
            await session.send(frame)

        handlers = {"run/open": replying("run_open_ok"), "run/cancel": closed}
        async with FakeSupervisor(handlers) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                async with client.run():
                    pass
        self.assertEqual(len(fake.of("run/cancel")), 1)

    async def test_a_forced_run_cancel_says_so(self) -> None:
        async with FakeSupervisor({"run/cancel": replying("run_cancel_ok")}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                ended = await client.cancel_run(RUN, force=True)
        self.assertEqual(ended, [marion.Cancelled(OTHER, False)])
        self.assertEqual(fake.of("run/cancel")[0]["params"], {"run_id": RUN, "force": True})

    async def test_a_review_in_a_run_names_the_run(self) -> None:
        async def attach(session: Session, request: dict[str, Any]) -> None:
            await session.send(answer("attach_ok_live", request), golden("event_exited_ok"))

        handlers = {
            "run/open": replying("run_open_ok"),
            "agent/spawn": replying("spawn_ok"),
            "node/attach": attach,
            "node/get": contract_ok,
            "run/cancel": replying("run_cancel_ok"),
        }
        async with FakeSupervisor(handlers) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                async with client.run() as run:
                    await run.review(CHILD, "reviewer")
        (spawned,) = fake.of("agent/spawn")
        self.assertEqual(spawned["params"]["review_of"], CHILD)
        self.assertEqual(spawned["params"]["run"], RUN)


class Landing(unittest.IsolatedAsyncioTestCase):
    async def test_land_sends_the_node_the_branch_and_the_mode(self) -> None:
        async with FakeSupervisor({"node/land": replying("land_ok")}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                landed = await client.land(child(), "integration")
        self.assertEqual(fake.of("node/land")[0]["params"], golden("land_request")["params"])
        self.assertEqual(
            landed,
            marion.Landed(
                agent_id=CHILD,
                branch=f"marion/{TASK}",
                commit="1" * 40,
                onto="integration",
                mode="ff",
                landed=True,
                note="fast-forwarded integration to 111111111111",
            ),
        )

    async def test_a_node_that_did_not_pass_is_refused_landing(self) -> None:
        async with FakeSupervisor({"node/land": replying("land_refused_unverified")}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(marion.Refused) as refused:
                    await client.land(CHILD, "integration", mode="branch")
        self.assertEqual(refused.exception.subject, "agent_id")
        self.assertIn("did not pass its verification", refused.exception.message)
        self.assertEqual(fake.of("node/land")[0]["params"]["mode"], "branch")


class States(unittest.TestCase):
    def test_a_launch_that_failed_reads_as_its_own_final_state_with_its_reason(self) -> None:
        row = {"agent_id": CHILD, "agent_type": "coder", "harness": "codex", "depth": 1,
               "state": "LaunchFailed", "reap_state": "Live",
               "attention": "codex: no mapping for marion tool `read`"}
        node = marion.NodeStatus.from_wire(row)
        self.assertEqual((node.state, node.exit_status), ("LaunchFailed", None))
        self.assertEqual(node.attention, "codex: no mapping for marion tool `read`")
        self.assertIsNone(marion.NodeStatus.from_wire({**row, "state": "Running"}).exit_status)

    def test_a_widened_child_names_the_axes_it_exceeds_its_caller_on(self) -> None:
        row = {"agent_id": CHILD, "agent_type": "coder", "harness": "codex", "depth": 1,
               "state": "Running", "reap_state": "Live"}
        self.assertEqual(marion.NodeStatus.from_wire(row).widened, ())
        widened = marion.NodeStatus.from_wire({**row, "widened": ["containment"]})
        self.assertEqual(widened.widened, ("containment",))


class TooOld(unittest.IsolatedAsyncioTestCase):
    async def test_a_supervisor_without_a_method_is_too_old_for_it(self) -> None:
        async with FakeSupervisor({"run/open": replying("old_supervisor_unknown_method")}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(marion.SupervisorTooOld) as caught:
                    await client.open_run()
                self.assertIs(client.wire.state, ConnectionState.READY)
        self.assertIsInstance(caught.exception, marion.Unsupported)
        self.assertEqual(caught.exception.feature, "run/frobnicate")
        self.assertTrue(caught.exception.message.startswith("supervisor too old for run/frobnicate"))

    async def test_a_supervisor_refusing_a_param_by_name_is_too_old_for_it(self) -> None:
        async with FakeSupervisor({"agent/spawn": replying("old_supervisor_unknown_param")}) as fake:
            async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket) as client:
                with self.assertRaises(marion.SupervisorTooOld) as caught:
                    await client.spawn("impl", "do it", base="main")
        self.assertEqual(caught.exception.feature, "`future_param` on agent/spawn")
        self.assertEqual(caught.exception.code, -32602)
        self.assertIn("supervisor too old for `future_param` on agent/spawn", str(caught.exception))

    def test_other_framing_errors_are_not_mistaken_for_age(self) -> None:
        from marion.types import error_from_wire

        for error in (
            {"code": -32602, "message": "agent/spawn: missing field `prompt`"},
            {"code": -32601, "message": "the fake has no a/b"},
            {"code": -32700, "message": "not JSON"},
        ):
            self.assertIs(type(error_from_wire(error)), marion.InvalidFrame, error)


class NoSupervisor(unittest.IsolatedAsyncioTestCase):
    """``connect()`` starts no supervisor; with none serving, it names the command that does."""

    async def test_no_socket_names_the_command_that_starts_a_supervisor(self) -> None:
        fake = FakeSupervisor()  # Never entered: its key is written, its socket never listens.
        try:
            with self.assertRaises(marion.ConnectionLost) as caught:
                async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket):
                    pass
            message = str(caught.exception)
            self.assertIn("no supervisor is serving", message)
            self.assertIn(f"`marion runs list --repo {fake.dir.resolve()} --state-dir {fake.state}`", message)
        finally:
            shutil.rmtree(fake.dir, ignore_errors=True)

    async def test_a_stale_socket_nobody_accepts_on_names_it_too(self) -> None:
        fake = FakeSupervisor()
        stale = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        stale.bind(str(fake.socket))  # Bound, never listening: what a killed supervisor leaves.
        try:
            with self.assertRaises(marion.ConnectionLost) as caught:
                async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket):
                    pass
            self.assertIn("marion runs list --repo", str(caught.exception))
        finally:
            stale.close()
            shutil.rmtree(fake.dir, ignore_errors=True)

    async def test_no_operator_key_names_the_command_too(self) -> None:
        fake = FakeSupervisor()
        (fake.state / "operator.key").unlink()
        try:
            with self.assertRaises(FileNotFoundError) as caught:
                async with marion.connect(fake.dir, state_dir=fake.state, socket_path=fake.socket):
                    pass
            self.assertIn("no supervisor has started", str(caught.exception))
            self.assertIn("marion runs list --repo", str(caught.exception))
        finally:
            shutil.rmtree(fake.dir, ignore_errors=True)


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

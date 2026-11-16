"""``output=``: the JSON Schema derived from a type, and ``data`` read back as that type. Pure: no
supervisor."""

from __future__ import annotations

import dataclasses
import enum
import unittest
from typing import Any, Dict, List, Literal, Optional, TypedDict, Union

from marion._output import output_schema


class Kind(enum.Enum):
    CODE = "code"
    DOCS = "docs"


@dataclasses.dataclass
class Task:
    id: str
    task: str
    after: List[str] = dataclasses.field(default_factory=list)
    kind: Kind = Kind.CODE
    weight: Optional[float] = None


@dataclasses.dataclass
class Plan:
    tasks: list[Task]
    mode: Literal["fast", "slow"] = "fast"
    notes: Dict[str, int] = dataclasses.field(default_factory=dict)


class Scores(TypedDict, total=False):
    best: int
    by_file: dict[str, list[float]]


class Required(TypedDict):
    name: str


@dataclasses.dataclass
class Loop:
    next: Optional[Loop] = None


@dataclasses.dataclass
class Maybe:
    n: int | None


class Schemas(unittest.TestCase):
    def test_a_dict_is_sent_as_given_and_its_data_comes_back_as_json(self) -> None:
        schema = {"type": "object", "properties": {"ok": {"type": "boolean"}}}
        sent, read = output_schema(schema)
        self.assertEqual(sent, schema)
        self.assertEqual(read({"ok": True}), {"ok": True})

    def test_a_dataclass_is_an_object_with_its_fields_its_defaults_optional(self) -> None:
        sent, _ = output_schema(Plan)
        self.assertEqual(sent["type"], "object")
        self.assertEqual(sent["title"], "Plan")
        self.assertEqual(sent["required"], ["tasks"])
        self.assertIs(sent["additionalProperties"], False)
        self.assertEqual(sent["properties"]["mode"], {"enum": ["fast", "slow"]})
        self.assertEqual(
            sent["properties"]["notes"], {"type": "object", "additionalProperties": {"type": "integer"}}
        )
        task = sent["properties"]["tasks"]["items"]
        self.assertEqual(task["required"], ["id", "task"])
        self.assertEqual(task["properties"]["after"], {"type": "array", "items": {"type": "string"}})
        self.assertEqual(task["properties"]["kind"], {"enum": ["code", "docs"]})
        self.assertEqual(
            task["properties"]["weight"], {"anyOf": [{"type": "number"}, {"type": "null"}]}
        )

    def test_a_typed_dict_keeps_its_required_keys_and_allows_others(self) -> None:
        sent, read = output_schema(Scores)
        self.assertEqual(sent["required"], [])
        self.assertNotIn("additionalProperties", sent)
        self.assertEqual(
            sent["properties"]["by_file"],
            {"type": "object", "additionalProperties": {"type": "array", "items": {"type": "number"}}},
        )
        self.assertEqual(output_schema(Required)[0]["required"], ["name"])
        self.assertEqual(read({"best": 3, "extra": "kept"}), {"best": 3, "extra": "kept"})

    def test_a_pep_604_union_is_any_of(self) -> None:
        self.assertEqual(
            output_schema(Maybe)[0]["properties"]["n"], {"anyOf": [{"type": "integer"}, {"type": "null"}]}
        )

    def test_an_optional_is_any_of(self) -> None:
        @dataclasses.dataclass
        class Old:
            n: Optional[int]

        self.assertEqual(
            output_schema(Old)[0]["properties"]["n"], {"anyOf": [{"type": "integer"}, {"type": "null"}]}
        )

    def test_what_json_schema_cannot_spell_is_refused_before_sending(self) -> None:
        @dataclasses.dataclass
        class Tuple:
            pair: tuple[int, int]

        @dataclasses.dataclass
        class IntKeys:
            m: dict[int, str]

        for bad in (Tuple, IntKeys, Loop, int, "a string", [1]):
            with self.assertRaises(TypeError, msg=repr(bad)):
                output_schema(bad)


class Reading(unittest.TestCase):
    def test_a_dataclass_is_built_back_with_its_nested_records_and_enums(self) -> None:
        _, read = output_schema(Plan)
        plan = read(
            {
                "tasks": [
                    {"id": "a", "task": "do a", "after": [], "kind": "docs", "weight": 2},
                    {"id": "b", "task": "do b", "after": ["a"], "weight": None},
                ],
                "mode": "slow",
            }
        )
        self.assertEqual(
            plan,
            Plan(
                tasks=[
                    Task("a", "do a", [], Kind.DOCS, 2),
                    Task("b", "do b", ["a"], Kind.CODE, None),
                ],
                mode="slow",
            ),
        )

    def test_a_union_reads_the_arm_the_value_fits(self) -> None:
        @dataclasses.dataclass
        class Either:
            v: Union[Task, List[int], str]

        _, read = output_schema(Either)
        self.assertEqual(read({"v": {"id": "x", "task": "t"}}).v, Task("x", "t"))
        self.assertEqual(read({"v": [1, 2]}).v, [1, 2])
        self.assertEqual(read({"v": "s"}).v, "s")


class Pydantic(unittest.TestCase):
    def test_a_pydantic_like_model_has_its_defs_written_in_place(self) -> None:
        class Model:
            @classmethod
            def model_json_schema(cls) -> dict[str, Any]:
                return {
                    "title": "Model",
                    "type": "object",
                    "properties": {
                        "inner": {"$ref": "#/$defs/Inner"},
                        "maybe": {"anyOf": [{"$ref": "#/$defs/Inner"}, {"type": "null"}]},
                    },
                    "required": ["inner"],
                    "$defs": {"Inner": {"type": "object", "properties": {"n": {"type": "integer"}}}},
                }

            @classmethod
            def model_validate(cls, data: Any) -> tuple[str, Any]:
                return ("validated", data)

        sent, read = output_schema(Model)
        inner = {"type": "object", "properties": {"n": {"type": "integer"}}}
        self.assertNotIn("$defs", sent)
        self.assertEqual(sent["properties"]["inner"], inner)
        self.assertEqual(sent["properties"]["maybe"]["anyOf"][0], inner)
        self.assertEqual(read({"inner": {"n": 1}}), ("validated", {"inner": {"n": 1}}))

    def test_a_self_referring_model_is_refused(self) -> None:
        class Node:
            __name__ = "Node"

            @classmethod
            def model_json_schema(cls) -> dict[str, Any]:
                return {"$ref": "#/$defs/Node", "$defs": {"Node": {"properties": {"next": {"$ref": "#/$defs/Node"}}}}}

            @classmethod
            def model_validate(cls, data: Any) -> Any:
                return data

        with self.assertRaises(TypeError):
            output_schema(Node)


if __name__ == "__main__":
    unittest.main()

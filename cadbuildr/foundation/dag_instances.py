"""Part instances: a repeated part travels once.

A DAG writes every copy of a part in full: every node below a part hangs off
the part's frame and node ids are content hashes, so 2040 copies of one wood
screw are 2040 full subtrees. Copies of one part differ only in the part's
frame and name, so on the wire a copy can be a reference::

    "<copy id>": {"type": <PartInstance>, "params": {"ids": {"<template node>": "<copy node>"}},
                  "deps": {"of": "<template PartRoot id>", "frame": "<copy frame>", "name": "<copy name>"}}

``of`` is the first copy, written in full. Expanding clones the template's
nodes that depend on its frame or name, with the copy's frame and name in
their place. A clone keeps the copy's original id when a node outside the
copy points at it (``ids``) and gets ``<template node id>~<copy id>``
otherwise. The expanded DAG has the same content as the original (same
content keys and revision id), so a consumer that expands first sees the
model it always saw.

Compacting is a transport step (``show_dag(..., part_instances=True)`` or
:func:`compact_part_instances` right before a request); kernel-api expands.
The CADbuildr viewer reads and writes the same format in TypeScript; both are
checked against the same fixtures.
"""

from __future__ import annotations

import json
from typing import Any, Dict, List, Tuple

PART_INSTANCE_TYPE = "PartInstance"
_PART_ROOT_TYPE = "PartRoot"
_DERIVED_ID_SEP = "~"


def _refs(value: Any, dag: Dict[str, Any]):
    if isinstance(value, str):
        if value in dag:
            yield value
    elif isinstance(value, list):
        for v in value:
            yield from _refs(v, dag)


def _map_refs(value: Any, mapping: Dict[str, str]) -> Any:
    if isinstance(value, str):
        return mapping.get(value, value)
    if isinstance(value, list):
        return [_map_refs(v, mapping) for v in value]
    return value


def _children(dag: Dict[str, Any], node_id: str) -> List[str]:
    out: List[str] = []
    for v in (dag[node_id].get("deps") or {}).values():
        out.extend(_refs(v, dag))
    return out


def _private_nodes(dag: Dict[str, Any], part_id: str, frame: str, name: str) -> List[str]:
    """Nodes of the part that depend on its frame or name, post-order, the part last."""
    reaches: Dict[str, bool] = {part_id: False}
    order: List[str] = []
    stack: List[Tuple[str, List[str], int]] = [(part_id, _children(dag, part_id), 0)]
    while stack:
        node_id, children, i = stack[-1]
        if i < len(children):
            stack[-1] = (node_id, children, i + 1)
            child = children[i]
            if child in (frame, name):
                reaches[node_id] = True
            elif child not in reaches:
                reaches[child] = False
                stack.append((child, _children(dag, child), 0))
            continue
        stack.pop()
        r = reaches[node_id] or any(
            c not in (frame, name) and reaches.get(c) is True for c in children
        )
        reaches[node_id] = r
        if r:
            order.append(node_id)
    return order


def _template_key(dag: Dict[str, Any], priv: List[str], frame: str, name: str) -> str:
    pos = {node_id: i for i, node_id in enumerate(priv)}

    def rename(v: Any) -> Any:
        if isinstance(v, str):
            if v == frame:
                return "$F"
            if v == name:
                return "$N"
            if v in pos:
                return f"${pos[v]}"
            return v
        if isinstance(v, list):
            return [rename(x) for x in v]
        return v

    lines = []
    for node_id in priv:
        n = dag[node_id]
        deps = {k: rename(v) for k, v in (n.get("deps") or {}).items()}
        lines.append(
            json.dumps(
                [n["type"], n.get("params"), deps, n.get("src"), n.get("fieldSrc")],
                sort_keys=True,
            )
        )
    return "\n".join(lines)


def has_part_instances(dag: Dict[str, Any]) -> bool:
    return PART_INSTANCE_TYPE in (dag.get("serializableNodes") or {})


def compact_part_instances(dag: Dict[str, Any]) -> Dict[str, Any]:
    """Write every repeated part once and its other copies as ``PartInstance``
    nodes. Returns ``dag`` itself when no part repeats (never mutates it)."""
    registry = dag.get("serializableNodes") or {}
    part_type = registry.get(_PART_ROOT_TYPE)
    if part_type is None or PART_INSTANCE_TYPE in registry:
        return dag
    nodes: Dict[str, Any] = dag["DAG"]

    parts = []
    owners: Dict[str, int] = {}
    for node_id, node in nodes.items():
        if node.get("type") != part_type:
            continue
        deps = node.get("deps") or {}
        frame, name = deps.get("frame"), deps.get("name")
        if not isinstance(frame, str) or not isinstance(name, str):
            continue
        if frame not in nodes or name not in nodes:
            continue
        priv = _private_nodes(nodes, node_id, frame, name)
        for p in priv:
            owners[p] = owners.get(p, 0) + 1
        parts.append((node_id, frame, name, priv))

    groups: Dict[str, list] = {}
    for part in parts:
        if any(owners[p] > 1 for p in part[3]):
            continue  # built on another part's frame: neither can be instanced
        groups.setdefault(_template_key(nodes, part[3], part[1], part[2]), []).append(part)

    removed: Dict[str, Tuple[str, str]] = {}
    instances: Dict[str, Dict[str, Any]] = {}
    for group in groups.values():
        if len(group) < 2:
            continue
        template = group[0]
        for copy_id, frame, name, priv in group[1:]:
            instances[copy_id] = {"of": template[0], "frame": frame, "name": name, "ids": {}}
            for i, node_id in enumerate(priv):
                if node_id != copy_id:
                    removed[node_id] = (copy_id, template[3][i])
    if not instances:
        return dag

    def keep(ref: str) -> None:
        hit = removed.get(ref)
        if hit:
            instances[hit[0]]["ids"][hit[1]] = ref

    for node_id, node in nodes.items():
        if node_id in removed or node_id in instances:
            continue
        for v in (node.get("deps") or {}).values():
            for ref in _refs(v, nodes):
                keep(ref)
    for inst in instances.values():
        keep(inst["frame"])
        keep(inst["name"])
    if dag.get("rootNodeId"):
        keep(dag["rootNodeId"])

    new_registry = dict(registry)
    instance_type = max(list(registry.values()) + [-1]) + 1
    new_registry[PART_INSTANCE_TYPE] = instance_type

    out: Dict[str, Any] = {}
    for node_id, node in nodes.items():
        if node_id in removed:
            continue
        inst = instances.get(node_id)
        if inst is None:
            out[node_id] = node
            continue
        params = {"ids": inst["ids"]} if inst["ids"] else {}
        out[node_id] = {
            "type": instance_type,
            "params": params,
            "deps": {"of": inst["of"], "frame": inst["frame"], "name": inst["name"]},
        }
    return {**dag, "DAG": out, "serializableNodes": new_registry}


def expand_part_instances(dag: Dict[str, Any]) -> Dict[str, Any]:
    """Replace every ``PartInstance`` with the full copy it stands for.
    Returns ``dag`` itself when it holds none."""
    registry = dag.get("serializableNodes") or {}
    instance_type = registry.get(PART_INSTANCE_TYPE)
    if instance_type is None:
        return dag
    nodes: Dict[str, Any] = dag["DAG"]
    templates: Dict[str, List[str]] = {}
    out: Dict[str, Any] = {}
    for node_id, node in nodes.items():
        if node.get("type") != instance_type:
            out[node_id] = node
            continue
        deps = node.get("deps") or {}
        of, frame, name = deps.get("of"), deps.get("frame"), deps.get("name")
        template = nodes.get(of) if isinstance(of, str) else None
        if (
            template is None
            or template.get("type") == instance_type
            or not isinstance(frame, str)
            or not isinstance(name, str)
        ):
            raise ValueError(f"PartInstance {node_id}: needs of (a PartRoot), frame and name")
        t_frame, t_name = template["deps"]["frame"], template["deps"]["name"]
        priv = templates.get(of)
        if priv is None:
            priv = templates[of] = _private_nodes(nodes, of, t_frame, t_name)
        ids = (node.get("params") or {}).get("ids") or {}
        mapping = {t_frame: frame, t_name: name}
        for t in priv:
            mapping[t] = node_id if t == of else ids.get(t, f"{t}{_DERIVED_ID_SEP}{node_id}")
        for t in priv:
            src = nodes[t]
            clone = dict(src)
            clone["deps"] = {k: _map_refs(v, mapping) for k, v in (src.get("deps") or {}).items()}
            out[mapping[t]] = clone
    new_registry = dict(registry)
    del new_registry[PART_INSTANCE_TYPE]
    return {**dag, "DAG": out, "serializableNodes": new_registry}

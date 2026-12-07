"""DAG output helpers: source metadata keys, hash-id formatting, cycle checks.

The model → DAG conversion itself runs in the Rust core
(``cadbuildr_foundation_core.to_dag``); this module holds the pure-Python parts
of the DAG format that other code reads (they used to be generated under
``gen/dag``).
"""

from __future__ import annotations

import hashlib
import json
from typing import Any, Callable, Dict, Optional  # noqa: F401

# Instance ``__dict__`` key holding where a model was built in user code:
# ``{"src": SourceRef, "fieldSrc": {field: SourceRef}}``. Written by
# ``cadbuildr.foundation.source_capture``; never a field, so it never reaches
# equality or the hashed node content.
SOURCE_ATTR = "_dag_source"

# Node keys that carry source metadata. They are attached *after* the node is
# hashed, so node ids are identical with and without them.
SOURCE_NODE_KEYS = ("src", "fieldSrc")

DAG_VERSION_FORMAT = "2.0"


def get_source(obj: Any) -> Optional[Dict[str, Any]]:
    """Return the source metadata recorded on ``obj``, if any."""
    data = getattr(obj, "__dict__", None)
    if not data:
        return None
    return data.get(SOURCE_ATTR)


def compute_hash(content: Dict) -> str:
    """SHA-256 of the canonical JSON of ``content`` (node ids)."""
    return hashlib.sha256(
        json.dumps(content, sort_keys=True).encode("utf-8")
    ).hexdigest()


def format_dag(dag: dict, root_node_id: str, type_registry: Dict[str, int]) -> dict:
    """Wrap a DAG of full-hash ids (``pydantic_to_dag`` memo) in the output
    format, with ids shortened to their minimal unique prefixes."""
    truncated_dag, truncated_root_id = _truncate_dag_hashes(dag, root_node_id)
    return {
        "version": DAG_VERSION_FORMAT,
        "rootNodeId": truncated_root_id,
        "DAG": truncated_dag,
        "serializableNodes": type_registry,
    }


def pydantic_to_dag(
    obj: Any,
    memo: Dict[str, Any],
    type_registry: Dict[str, int],
    hooks: Any = None,
    with_source: bool = False,
) -> str:
    """Convert ``obj`` (and everything it references) into DAG nodes.

    Fills ``memo`` (full hash id → node) and returns the root id; ``format_dag``
    turns the result into the output format. Kept under its historical name;
    ``hooks`` is ignored (the Foundation traversal rules are built into the core).
    """
    from ._core import native

    return native.to_dag_raw(obj, memo, type_registry, with_source)


def _truncate_dag_hashes(
    dag: dict, root_hash: str, initial_length: int = 4
) -> tuple[dict, str]:
    """Use the shortest unique prefix (at least ``initial_length``) of each id."""

    def common_prefix_length(a: str, b: str) -> int:
        n = min(len(a), len(b))
        i = 0
        while i < n and a[i] == b[i]:
            i += 1
        return i

    sorted_hashes = sorted(dag.keys())
    n = len(sorted_hashes)
    prefixes: Dict[str, int] = {}
    for i, h in enumerate(sorted_hashes):
        length = initial_length
        if i > 0:
            length = max(length, common_prefix_length(h, sorted_hashes[i - 1]) + 1)
        if i < n - 1:
            length = max(length, common_prefix_length(h, sorted_hashes[i + 1]) + 1)
        prefixes[h] = min(length, len(h))

    id_map: Dict[str, str] = {}
    seen: set = set()
    for h in sorted_hashes:
        length = prefixes[h]
        tid = h[:length]
        while tid in seen and tid != h:
            length += 1
            if length > len(h):
                raise ValueError(f"Cannot truncate hash {h} to a unique ID.")
            tid = h[:length]
        id_map[h] = tid
        seen.add(tid)

    truncated: Dict[str, Any] = {}
    for full, node in dag.items():
        out: Dict[str, Any] = {
            "type": node["type"],
            "params": node["params"],
            "deps": {},
        }
        for key in SOURCE_NODE_KEYS:
            if key in node:
                out[key] = node[key]
        for k, v in node.get("deps", {}).items():
            out["deps"][k] = (
                [id_map.get(d, d) for d in v]
                if isinstance(v, list)
                else id_map.get(v, v)
            )
        truncated[id_map[full]] = out
    return truncated, id_map[root_hash]


# ------------------------------------------------------------------ cycle checks
def _build_node_info(dag_dict: dict, node_type_id: int, link_field: str) -> dict:
    """Build node info map from DAG for a specific node type and link field."""
    node_info = {}
    for node_id, node in dag_dict.items():
        if node.get("type") == node_type_id:
            # Get node name if available
            name_node_id = node["deps"].get("name", "")
            name = (
                dag_dict.get(name_node_id, {}).get("params", {}).get("value", "unknown")
            )
            link_id = node["deps"].get(link_field)
            node_info[node_id] = {
                "name": name,
                link_field: link_id,
            }
    return node_info


def _dfs_follow_link(
    node_id: str,
    dag_dict: dict,
    node_type_id: int,
    link_field: str,
    visited: set,
    rec_stack: set,
    path: list,
) -> tuple[bool, list]:
    """DFS following a specific link field in nodes of a specific type."""
    if node_id not in dag_dict:
        return False, []

    node = dag_dict[node_id]
    # Only check nodes of the specified type
    if node.get("type") != node_type_id:
        return False, []

    # If node is in recursion stack, we found a cycle
    if node_id in rec_stack:
        cycle_path = path + [node_id]
        return True, cycle_path

    # If already visited (but not in stack), no cycle through this path
    if node_id in visited:
        return False, []

    visited.add(node_id)
    rec_stack.add(node_id)

    # Follow the specified link field
    if "deps" in node and link_field in node["deps"]:
        link_id = node["deps"][link_field]
        if link_id and isinstance(link_id, str):
            has_cycle, cycle_path = _dfs_follow_link(
                link_id,
                dag_dict,
                node_type_id,
                link_field,
                visited,
                rec_stack,
                path + [node_id],
            )
            if has_cycle:
                rec_stack.remove(node_id)
                return True, cycle_path

    rec_stack.remove(node_id)
    return False, []


def has_link_cycle(
    dag: Dict[str, Any], node_type_name: str, link_field: str
) -> tuple[bool, list, dict]:
    """
    Check for cycles following a specific link field in nodes of a specific type.

    Args:
        dag: The DAG dictionary with 'DAG' key containing {node_id: node_content}
        node_type_name: Name of the node type to check
        link_field: Name of the field to follow (e.g., "top_frame")

    Returns:
        (has_cycle: bool, cycle_path: list, node_info: dict)
    """
    if "DAG" not in dag:
        return False, [], {}

    dag_dict = dag["DAG"]
    serializable_nodes = dag.get("serializableNodes", {})
    node_type_id = serializable_nodes.get(node_type_name, -1)
    if node_type_id == -1:
        return False, [], {}

    # Build node info map
    node_info = _build_node_info(dag_dict, node_type_id, link_field)

    # Check all nodes of the specified type
    for node_id, node in dag_dict.items():
        if node.get("type") == node_type_id:
            visited: set = set()
            rec_stack: set = set()
            has_cycle, cycle_path = _dfs_follow_link(
                node_id, dag_dict, node_type_id, link_field, visited, rec_stack, []
            )
            if has_cycle:
                return True, cycle_path, node_info

    return False, [], node_info


def print_node_hierarchy_report(
    dag: Dict[str, Any], node_info: dict, node_type_name: str, link_field: str
):
    """Print detailed node hierarchy report for debugging."""
    print(f"\n{node_type_name.upper()} HIERARCHY REPORT:")
    for node_id, info in node_info.items():
        link_name = (
            node_info.get(info[link_field], {}).get("name", "unknown")
            if info[link_field]
            else "None"
        )
        print(
            f"  {node_id} ({info['name']}) -> {link_field}: {info[link_field]} ({link_name})"
        )


def _dfs_general(node: str, dag_dict: dict, visited: set, rec_stack: set) -> bool:
    """DFS for general cycle detection."""
    # Skip if node doesn't exist in DAG
    if node not in dag_dict:
        return False

    # If the node is already in the recursion stack, we found a cycle
    if node in rec_stack:
        return True
    # If the node is already visited, skip it
    if node in visited:
        return False

    # Mark the node as visited and add it to the recursion stack
    visited.add(node)
    rec_stack.add(node)

    # Recur for all the dependencies (children) of the node
    node_content = dag_dict[node]
    if "deps" in node_content:
        for child in node_content["deps"].values():
            # If the child is a list, iterate over each element
            if isinstance(child, list):
                for item in child:
                    if isinstance(item, str) and _dfs_general(
                        item, dag_dict, visited, rec_stack
                    ):
                        return True
            elif isinstance(child, str):
                if _dfs_general(child, dag_dict, visited, rec_stack):
                    return True

    # Remove the node from the recursion stack
    rec_stack.remove(node)
    return False


def has_cycle(dag: Dict[str, Any]) -> bool:
    """
    Check if a directed acyclic graph (DAG) has a cycle.

    Args:
        dag: The DAG dictionary. Can be either:
            - Old format: dict of {node_id: node_content}
            - New format: dict with 'DAG' key containing {node_id: node_content}

    Returns:
        True if a cycle is detected, False otherwise.
    """
    # Handle new format (with 'DAG' key) or old format (direct dict)
    if "DAG" in dag:
        dag_dict = dag["DAG"]
    else:
        dag_dict = dag

    # Iterate through all nodes in the graph
    visited: set = set()
    for node in dag_dict:
        if node not in visited:
            rec_stack: set = set()
            if _dfs_general(node, dag_dict, visited, rec_stack):
                return True

    return False

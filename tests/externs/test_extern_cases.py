"""Every hand-written extern, run on many inputs, gives the result the original
Python implementation gave.

Each ``cases_<group>.py`` prints ``{case: result}`` as JSON; ``expected_<group>.json``
holds a hash of each case's normalized result, recorded from the Python
implementations before they moved to the Rust core (source-capture and paint
cases from the pydantic release). A failure names the cases whose result changed.

Results are normalized so they compare across platforms (libm / BLAS differ in
the last digits between macOS and Linux): floats keep 6 significant digits and
near-zero values become 0, DAG node ids (content hashes of exact floats) become
their position in a walk from the root, file paths their base name, and raw DAG
hashes are dropped, and errno messages keep only the number.
"""

import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys

import pytest

HERE = pathlib.Path(__file__).parent
GROUPS = ["shapes", "derives", "ops", "assembly", "paint"]
_FLOAT_TEXT = re.compile(r"-?\d+\.\d+(?:e[+-]?\d+)?")
# ``OverflowError: (34, 'Result too large')``: the strerror text is the libc's.
_ERRNO = re.compile(r"\((\d+), '[^']*'\)")


def _num(x):
    # Values that are zero up to rounding (1e-17 vs -2e-16) and the last
    # digits of trig/sqrt chains differ between libms.
    if abs(x) < 1e-9:
        return 0.0
    return float(f"{x:.6g}")


def _dag(d):
    """A show_dag() result with node ids replaced by walk order."""
    nodes = d["DAG"]
    order, seen = [], set()
    stack = [d.get("rootNodeId")]
    while stack:
        nid = stack.pop()
        if nid in seen or nid not in nodes:
            continue
        seen.add(nid)
        order.append(nid)
        deps = nodes[nid].get("deps", {})
        for k in sorted(deps, reverse=True):
            v = deps[k]
            stack.extend(reversed(v) if isinstance(v, list) else [v])
    rest = [k for k in nodes if k not in seen]
    rest.sort(key=lambda k: json.dumps(normalize(nodes[k]), sort_keys=True))
    index = {k: i for i, k in enumerate(order + rest)}

    def ref(v):
        if isinstance(v, list):
            return [ref(x) for x in v]
        return index.get(v, v)

    out = []
    for k in order + rest:
        n = dict(nodes[k])
        n["deps"] = {a: ref(b) for a, b in n.get("deps", {}).items()}
        out.append(normalize(n))
    rest_keys = {
        k: normalize(v) for k, v in d.items() if k not in ("DAG", "rootNodeId")
    }
    return {"nodes": out, **rest_keys}


def normalize(v):
    if isinstance(v, float):
        return _num(v)
    if isinstance(v, str):
        if v.startswith('{"DAG"'):
            return _dag(json.loads(v))
        if _FLOAT_TEXT.fullmatch(v):
            return repr(_num(float(v)))
        if v.startswith("f:"):  # a float the cases script tagged
            try:
                return "f:" + repr(_num(float(v[2:])))
            except ValueError:
                return v
        return _ERRNO.sub(r"(\1)", v)
    if isinstance(v, list):
        return [normalize(x) for x in v]
    if isinstance(v, dict):
        if "DAG" in v and "rootNodeId" in v:
            return _dag(v)
        out = {}
        for k, x in v.items():
            if k == "dag_sha":
                continue
            if k == "file" and isinstance(x, str):
                x = os.path.basename(x)
            out[k] = normalize(x)
        return out
    return v


def digest(value):
    text = json.dumps(normalize(value), sort_keys=True, default=repr)
    return hashlib.sha256(text.encode()).hexdigest()[:16]


# The hashes were recorded on Python 3.12. Older Pythons give different results
# for two groups: source capture has no column positions before 3.11, and the
# sketch solver's float sums round differently before 3.12, whose sum() uses
# compensated summation.
_MIN_PYTHON = {"ops": (3, 11), "assembly": (3, 12)}


@pytest.mark.parametrize("group", GROUPS)
def test_extern_cases_match_python(group):
    need = _MIN_PYTHON.get(group, (3, 0))
    if sys.version_info < need:
        pytest.skip(
            f"{group} hashes were recorded on Python 3.12; needs {need[0]}.{need[1]}+"
        )
    # The child sees this interpreter's import path.
    env = dict(os.environ, PYTHONHASHSEED="0", PYTHONPATH=os.pathsep.join(sys.path))
    env.pop("CADBUILDR_WITH_SOURCE", None)
    run = subprocess.run(
        [sys.executable, f"cases_{group}.py"],
        cwd=HERE,  # source-capture paths are relative to it
        env=env,
        capture_output=True,
        text=True,
        timeout=600,
    )
    assert run.returncode == 0, run.stderr[-3000:]
    result, _ = json.JSONDecoder().raw_decode(run.stdout)
    got = {k: digest(v) for k, v in result.items()}
    expected = json.loads((HERE / f"expected_{group}.json").read_text())
    changed = sorted(k for k in expected if got.get(k) != expected[k])
    extra = sorted(set(got) - set(expected))
    assert not changed and not extra, f"changed: {changed[:40]} new: {extra[:20]}"

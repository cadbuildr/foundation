"""Running a design locally: check warnings print once per distinct
issue, and ``show()`` with no viewer says what to do instead of an error."""

import io
from contextlib import redirect_stdout

import pytest

from cadbuildr.foundation import (
    Assembly,
    Extrusion,
    Part,
    Point,
    Rectangle,
    Sketch,
    issue,
    show,
)
from cadbuildr.foundation.coms import utils_webrtc
from cadbuildr.foundation.dag_utils import report_checks, show_dag


class Block(Part):
    """A vendor block whose release check fires once per instance."""

    def __init__(self):
        sk = Sketch(self.xy())
        self.add_operation(
            Extrusion(Rectangle.from_center_and_sides(Point(sk, 0, 0), 10, 10), 5)
        )

    def __checks__(self):
        return [issue("warning", "vendor.block.release", "dimensions unverified")]


class Rig(Assembly):
    def __init__(self, n=4):
        for _ in range(n):
            self.add_component(Block())


def _report(checks):
    out = io.StringIO()
    with redirect_stdout(out):
        report_checks(checks)
    return out.getvalue().splitlines()


def test_report_checks_prints_each_issue_once_with_part_count():
    lines = _report(show_dag(Rig(4))["checks"])
    assert lines == [
        "check: warning vendor.block.release (4 parts): dimensions unverified"
    ]


def test_report_checks_keeps_distinct_issues_and_skips_info():
    checks = [
        issue("warning", "a", "same", components=["p1"]),
        issue("warning", "a", "same", components=["p2"]),
        issue("warning", "a", "different", components=["p3"]),
        issue("error", "b", "broken", components=["p4"], fix="do x"),
        issue("info", "c", "fyi", components=["p5"]),
    ]
    assert _report(checks) == [
        "check: warning a (2 parts): same",
        "check: warning a: different",
        "check: error b: broken (fix: do x)",
    ]


def test_dag_keeps_every_instance_issue_for_the_viewer():
    assert len(show_dag(Rig(4))["checks"]) == 4


@pytest.fixture
def no_broker(monkeypatch):
    # Nothing listens on port 9: the POST fails to connect.
    monkeypatch.setattr(utils_webrtc, "BROKER_URL", "http://127.0.0.1:9/send")
    monkeypatch.delenv("CADBUILDR_SHOW", raising=False)


def test_show_without_viewer_prints_next_steps(no_broker, monkeypatch, capsys):
    monkeypatch.setattr(utils_webrtc, "_prototype_app_running", lambda: False)
    assert show(Rig(1)) is None
    captured = capsys.readouterr()
    assert "no viewer is running" in captured.err
    assert "Prototype app" in captured.err
    assert "cadbuildr-broker" in captured.err
    assert "CADBUILDR_SHOW=off" in captured.err
    assert "Error" not in captured.out + captured.err
    assert "Traceback" not in captured.out + captured.err


def test_show_points_at_running_prototype_app(no_broker, monkeypatch, capsys):
    monkeypatch.setattr(utils_webrtc, "_prototype_app_running", lambda: True)
    show(Rig(1))
    assert "Prototype app is running" in capsys.readouterr().err


@pytest.mark.parametrize("value", ["off", "0", "false", "no", "OFF"])
def test_show_off_builds_and_checks_without_a_viewer(monkeypatch, capsys, value):
    monkeypatch.setenv("CADBUILDR_SHOW", value)

    def fail(*_a, **_k):
        raise AssertionError("show_ext must not be called")

    monkeypatch.setattr(utils_webrtc, "show_ext", fail)
    assert show(Rig(2)) is None
    captured = capsys.readouterr()
    assert "vendor.block.release (2 parts)" in captured.out
    assert "no viewer" not in captured.err

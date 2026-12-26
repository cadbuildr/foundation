"""Story builder: writes cadbuildr/story.yaml in the schema the Hub's player reads."""

import pytest

from cadbuildr.foundation.story import Story, part_name
from cadbuildr.foundation.simulation import JointSpec


class Named:
    def __init__(self, name):
        self.name = type("P", (), {"value": name})()


def test_story_yaml_reads_like_the_schema(tmp_path):
    story = (
        Story(title="Geneva drive", formats=["hero", "gif"])
        .orbit(0.25, from_="iso")
        .move(
            Named("drive_wheel"),
            range=(0, 360),
            from_="top",
            caption="One turn: the star steps 90°",
        )
        .move("star*", back=False)
        .explode([["base_plate"], [Named("star_wheel"), "bearing*"]], distance=0.4)
        .focus(["drive_wheel"], zoom=1.4, title="Drive", duration=2)
        .path(["drive_wheel", "star_wheel"])
        .orbit(apart=True)
    )
    text = story.to_yaml()
    assert text.splitlines()[:4] == [
        "version: 1",
        'title: "Geneva drive"',
        "formats: [hero, gif]",
        "beats:",
    ]
    assert "  - move: { parts: [drive_wheel], range: [0, 360], from: top }" in text
    assert '    caption: "One turn: the star steps 90°"' in text
    assert "  - move: { parts: [star*], back: false }" in text
    assert (
        "  - explode: { groups: [[base_plate], [star_wheel, bearing*]], distance: 0.4 }"
        in text
    )
    assert "  - orbit: { apart: true }" in text
    written = story.save(root=str(tmp_path))
    assert written.endswith("cadbuildr/story.yaml")
    assert (tmp_path / "cadbuildr" / "story.yaml").read_text() == text
    yaml = pytest.importorskip("yaml")
    assert yaml.safe_load(text) == story.to_dict()


def test_parts_by_joint_spec_and_bad_input():
    spec = JointSpec(
        kind="revolute",
        name="j",
        parent="base",
        child="lid",
        origin=(0, 0, 0),
        axis=(0, 0, 1),
        slide_axis=(0, 0, 1),
        values=(0.0,),
        dofs=("angle",),
        limits=(None,),
    )
    assert part_name(spec) == "lid"
    with pytest.raises(ValueError):
        Story().orbit(from_="sideways")
    with pytest.raises(ValueError):
        Story(formats=["poster"])
    with pytest.raises(ValueError):
        Story().move("lid", range=(0,))
    with pytest.raises(TypeError):
        part_name(object())
    assert Story().to_yaml() == "version: 1\nbeats: []\n"


def test_play_keys_scale_over_the_beat_and_tracks():
    story = (
        Story()
        .play(
            [
                (2.0, {Named("drive_wheel"): 360}),
                (0.0, {"drive_wheel": 0, "star_wheel": 0}),
                (1.0, {"star_wheel": 90}),
            ],
            from_="top",
        )
        .play(track="walk", back=True)
    )
    text = story.to_yaml()
    assert (
        "  - play: { keys: [{ t: 0, pose: { drive_wheel: 0, star_wheel: 0 } }, "
        "{ t: 0.5, pose: { star_wheel: 90 } }, { t: 1, pose: { drive_wheel: 360 } }], from: top }"
        in text
    )
    assert "  - play: { track: walk, back: true }" in text
    with pytest.raises(ValueError):
        Story().play()
    with pytest.raises(ValueError):
        Story().play([(0, {"a": 1})])
    with pytest.raises(ValueError):
        Story().play(track="Walk Cycle")
    yaml = pytest.importorskip("yaml")
    assert yaml.safe_load(text) == story.to_dict()


def test_shots_write_the_schema():
    story = (
        Story(formats=["film"])
        .shot("push_in", Named("wheel"), lens=(35, 85), seconds=4)
        .shot("follow", "star", move=(Named("wheel"), (0, 360)), back=False)
        .shot("follow", "foot_*", play="walk")
        .shot("fly_through", through=["jamb_*", "crane"], hide="leaf", clip=True)
        .shot("arc", explode=True)
        .shot("arc", explode=0.4)
        .shot("arc", explode=[["a", "b"], "c"])
        .shot("hold", explode=False, cut=False, caption="Back together")
    )
    beats = story.to_dict()["beats"]
    assert beats[0] == {
        "shot": {"type": "push_in", "on": ["wheel"], "lens": [35.0, 85.0]},
        "duration": 2.0,
    }
    assert beats[1]["move"] == {
        "parts": ["wheel"],
        "range": [0.0, 360.0],
        "back": False,
    }
    assert beats[2]["play"] == {"track": "walk"}
    assert beats[3]["shot"] == {
        "type": "fly_through",
        "through": ["jamb_*", "crane"],
        "hide": ["leaf"],
        "clip": True,
    }
    assert [b["explode"] for b in beats[4:]] == [
        {},
        {"distance": 0.4},
        {"groups": [["a", "b"], ["c"]]},
        False,
    ]
    assert beats[7]["shot"]["cut"] is False
    # `on` is quoted: YAML 1.1 readers take a bare `on` for true.
    assert '"on": [wheel]' in story.to_yaml()
    yaml = pytest.importorskip("yaml")
    assert yaml.safe_load(story.to_yaml()) == story.to_dict()


@pytest.mark.parametrize(
    "args, kwargs, message",
    [
        (["zoom"], {}, "a shot is one of"),
        (["fly_through"], {}, "through="),
        (["fly_to", "a"], {}, "to="),
        (["follow"], {}, "on="),
        (["arc"], {"lens": 4}, "lens is a number"),
        (["arc"], {"frame": (1, 2, 3)}, "frame is a number"),
        (["arc"], {"ease": "bouncy"}, "ease is one of"),
        (["arc"], {"move": "a", "play": "walk"}, "move or play"),
        (["arc"], {"seconds": 0}, "seconds is"),
    ],
)
def test_bad_shots_say_what_is_wrong(args, kwargs, message):
    with pytest.raises(ValueError, match=message):
        Story().shot(*args, **kwargs)


def slider(x, turned=0.0):
    """A rail with a carriage at ``x``, and two feet of the same name."""
    from cadbuildr.foundation import Assembly, Circle, Extrusion, Part, Sketch

    def block(name):
        part = Part()
        sketch = Sketch(part.xy())
        part.add_operation(Extrusion(Circle(center=sketch.origin, radius=5), 10))
        part.name = name
        return part

    out = Assembly()
    out.add_component(block("rail"))
    carriage = block("carriage")
    carriage.translate([x, 0, 0])
    if turned:
        carriage.rotate([0, 0, 1], turned)
    out.add_component(carriage)
    for side in (-1, 1):
        foot = block("foot")
        foot.translate([0, side * (20 + x), 0])
        out.add_component(foot)
    return out


def test_record_keeps_where_the_parts_that_move_go():
    story = Story().record("slide", lambda t: slider(30 * t), samples=4)
    track = story.tracks["slide"]
    assert track["samples"] == 4
    assert "rail" not in track["parts"]
    path = [m[12] for m in track["parts"]["carriage"]]
    assert path == pytest.approx([0, 10, 20, 30])
    # Parts that share a name are told apart by their order.
    ends = sorted(v[-1][13] for k, v in track["parts"].items() if k.startswith("foot"))
    assert ends == pytest.approx([-30, 30])
    assert story.to_dag()["tracks"] == {"slide": track}


def test_record_is_relative_to_the_design_as_shown():
    story = Story().record(
        "slide", lambda t: slider(30 * t), samples=2, base=slider(30)
    )
    assert [m[12] for m in story.tracks["slide"]["parts"]["carriage"]] == pytest.approx(
        [-30, 0]
    )


def test_record_says_when_nothing_moves():
    with pytest.raises(ValueError, match="nothing moves"):
        Story().record("still", lambda t: slider(5), samples=2)
    with pytest.raises(ValueError, match="record 2 to"):
        Story().record("one", lambda t: slider(t), samples=1)


def test_show_sends_the_story_with_the_model(monkeypatch):
    from cadbuildr.foundation import dag_utils
    from cadbuildr.foundation.coms import utils_webrtc

    sent = []
    monkeypatch.setattr(utils_webrtc, "show_ext", lambda dag, *a: sent.append(dag))
    story = Story(title="Slider").shot("arc", play="slide")
    story.record("slide", lambda t: slider(30 * t), samples=2)
    dag_utils.show(slider(0), story=story)
    dag_utils.show(slider(0))
    assert sent[0]["story"]["doc"]["title"] == "Slider"
    assert list(sent[0]["story"]["tracks"]) == ["slide"]
    assert "story" not in sent[1]


def test_save_writes_the_recorded_motions_apart(tmp_path):
    story = Story().shot("arc", play="slide")
    story.record("slide", lambda t: slider(30 * t), samples=2)
    story.save(root=str(tmp_path))
    assert (tmp_path / "build/story-tracks/slide.story-track.json").exists()


def test_build_ghost_and_set():
    story = Story(set="sea", water=0).shot(
        "arc",
        build=[["hull"], ["mast", "sail*"]],
        build_from="top",
        ghost="hull",
        seconds=4,
    )
    beat = story.to_dict()["beats"][0]
    assert beat["build"]["steps"] == [["hull"], ["mast", "sail*"]]
    with pytest.raises(ValueError, match="set is one of"):
        Story(set="moon")

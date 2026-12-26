"""Project stories from Python: how a design is shown turning, coming apart and moving.

A story is ``cadbuildr/story.yaml`` in the project repo: a list of beats that
name parts, never coordinates. The Hub's build check renders it into the
clips on the project card and page (and social formats), with the CADbuildr
player; the Prototype app previews it. This module writes that file from
code, so a design and its story live side by side::

    from cadbuildr.foundation.story import Story

    story = (
        Story(title="Geneva drive", formats=["hero", "square"])
        .orbit(turns=0.25, from_="iso")
        .move(drive_wheel, range=(0, 360), from_="top", caption="One turn of the drive wheel")
        .move(star_wheel, range=(0, 90), back=False)
        .explode()
        .orbit(turns=0.25, apart=True)
    )
    story.save()  # cadbuildr/story.yaml

Beats:

* ``orbit``: turn the camera around the model (``apart=True`` keeps an
  exploded model apart).
* ``focus``: frame some parts, dimming the rest.
* ``explode``: pull groups of parts apart.
* ``path``: travel the camera through parts.
* ``move``: the joints that place the given parts go through ``range``
  (degrees for a turning joint, millimetres for a sliding one), else through
  the joints' limits, and back unless ``back=False``. Name the part a joint
  places (its child), not the joint: joints have no names.
* ``play``: several joints together, so a mechanism moves as it really does.
  ``keys=[(t, {part: value}), ...]`` (times in any unit, scaled over the
  beat; a part a key leaves out keeps its last value), or ``track="walk"``:
  a recorded motion, the commit's ``walk.story-track.json`` artifact
  (``cadbuildr.motion.story_track`` writes it). Plays once unless ``back=True``.
* ``shot``: a camera move, as in a film. It cuts from the beat before it and
  names what it is about; the framing, the path and the lens come from the
  parts' own boxes, and the camera is kept out of the parts. The mechanism can
  run, or the model come apart, while the camera moves::

      film = (
          Story(title="Geneva drive", formats=["film"])
          .shot("push_in", drive_wheel, lens=85, seconds=4)
          .shot("follow", star_wheel, move=(drive_wheel, (0, 360)), seconds=6)
          .shot("fly_through", through=["door_jamb_*", "crane"], hide="door_leaf")
          .shot("arc", explode=True, seconds=5)
      )

  ``formats=["film"]`` renders it at 1280×720 (``"reel"``: 720×1280), as long
  as its beats ask.

Parts are given as names (``"mast*"`` patterns match), or as the part,
assembly or :class:`~cadbuildr.foundation.simulation.JointSpec` itself (a
joint spec names its child).
"""

from __future__ import annotations

import json
import os
import re
from collections import Counter
from typing import (
    Any,
    Callable,
    Dict,
    Iterable,
    List,
    Mapping,
    Optional,
    Sequence,
    Tuple,
    Union,
)

STORY_PATH = "cadbuildr/story.yaml"
DIRECTIONS = ("front", "back", "left", "right", "top", "below", "iso", "iso-back")
SETS = ("studio", "sea")
BUILD_FROM = ("top", "below", "left", "right", "front", "back", "out")
LOOKS = ("studio", "dusk", "blueprint", "noir")
FORMATS = ("card", "hero", "square", "vertical", "gif", "film", "reel")
MAX_PLAY_KEYS = 24
#: Seconds one unit of a beat's ``duration`` lasts in a clip.
BEAT_SECONDS = 2.0
SHOTS = {
    "push_in": "move closer to the subject",
    "pull_out": "move away from it",
    "arc": "circle it",
    "truck": "slide sideways past it",
    "crane": "rise from low to high, looking at it",
    "reveal": "start on the subject, end on the whole model",
    "fly_to": "travel from one part (on) to another (to)",
    "fly_through": "pass through openings or parts (through), in order",
    "follow": "travel with a moving part",
    "hold": "stand still",
}
EASES = ("soft", "linear", "in", "out", "in-out")

PartRef = Union[str, Any]
Span = Union[float, Tuple[float, float]]


def part_name(part: PartRef) -> str:
    """The name a story uses for a part: a string as is, else the component's or joint spec's name."""
    if isinstance(part, str):
        return part
    child = getattr(part, "child", None)  # simulation.JointSpec: the part it places
    if isinstance(child, str):
        return child
    name = getattr(part, "name", None)
    name = getattr(name, "value", name)
    if isinstance(name, str) and name:
        return name
    raise TypeError(f"story: {part!r} has no name; pass the part's name as a string")


def _names(parts: Union[PartRef, Iterable[PartRef]]) -> List[str]:
    if isinstance(parts, str) or not isinstance(parts, Iterable):
        parts = [parts]
    out = [part_name(p) for p in parts]
    if not out:
        raise ValueError("story: name at least one part")
    return out


def _direction(value: Optional[str]) -> Optional[str]:
    if value is not None and value not in DIRECTIONS:
        raise ValueError(
            f"story: from_ is one of {', '.join(DIRECTIONS)}, not {value!r}"
        )
    return value


def _span(name: str, value: Optional[Span], low: float, high: float) -> Any:
    """A number, or a (start, end) pair, within limits."""
    if value is None:
        return None
    pair = list(value) if isinstance(value, (tuple, list)) else [value]
    if (
        len(pair) not in (1, 2)
        or (len(pair) == 1 and isinstance(value, (tuple, list)))
        or not all(
            isinstance(v, (int, float)) and not isinstance(v, bool) and low <= v <= high
            for v in pair
        )
    ):
        raise ValueError(
            f"story: {name} is a number or (start, end), {low:g} to {high:g}"
        )
    numbers = [float(v) for v in pair]
    return numbers[0] if len(numbers) == 1 else numbers


def _move_body(
    parts: Union[PartRef, Iterable[PartRef]],
    range: Optional[Tuple[float, float]],  # noqa: A002 - the story field's name
    back: Optional[bool],
) -> Dict[str, Any]:
    span = None
    if range is not None:
        if len(range) != 2 or not all(isinstance(v, (int, float)) for v in range):
            raise ValueError("story: range is (start, end), in degrees or mm")
        span = [float(range[0]), float(range[1])]
    return {"parts": _names(parts), "range": span, "back": back}


def _play_body(
    keys: Optional[Sequence[Tuple[float, Dict[PartRef, float]]]],
    track: Optional[str],
    back: Optional[bool],
) -> Dict[str, Any]:
    if (keys is None) == (track is None):
        raise ValueError("story: play takes keys or a track")
    if track is not None:
        if not re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,63}", track):
            raise ValueError(
                "story: a track is a lowercase name (letters, digits, - and _)"
            )
        return {"track": track, "back": back}
    assert keys is not None
    frames = sorted(((float(t), pose) for t, pose in keys), key=lambda k: k[0])
    if not 2 <= len(frames) <= MAX_PLAY_KEYS:
        raise ValueError(
            f"story: play takes 2 to {MAX_PLAY_KEYS} keys; record a track for more"
        )
    start, end = frames[0][0], frames[-1][0]
    span = end - start
    if span <= 0:
        raise ValueError("story: play keys need different times")
    return {
        "keys": [
            {
                "t": round((t - start) / span, 4),
                "pose": {part_name(part): float(v) for part, v in pose.items()},
            }
            for t, pose in frames
        ],
        "back": back,
    }


def _is_range(value: Any) -> bool:
    return (
        isinstance(value, (tuple, list))
        and len(value) == 2
        and all(isinstance(v, (int, float)) for v in value)
    )


def _set(body: Dict[str, Any]) -> Dict[str, Any]:
    return {k: v for k, v in body.items() if v is not None}


class Story:
    """A project story, built beat by beat. Methods chain; :meth:`save` writes ``cadbuildr/story.yaml``."""

    def __init__(
        self,
        title: Optional[str] = None,
        *,
        entry: Optional[str] = None,
        look: Optional[str] = None,
        set: Optional[str] = None,  # noqa: A002 - the story field's name
        water: Optional[float] = None,
        formats: Optional[Sequence[str]] = None,
    ) -> None:
        if look is not None and look not in LOOKS:
            raise ValueError(f"story: look is one of {', '.join(LOOKS)}, not {look!r}")
        if set is not None and set not in SETS:
            raise ValueError(f"story: set is one of {', '.join(SETS)}, not {set!r}")
        for f in formats or ():
            if f not in FORMATS:
                raise ValueError(
                    f"story: formats are among {', '.join(FORMATS)}, not {f!r}"
                )
        self.title = title
        self.entry = entry
        self.look = look
        self.set = set
        self.water = water
        self.formats = list(formats) if formats is not None else None
        self.beats: List[Dict[str, Any]] = []
        #: Recorded motions by name, as ``build/story-tracks/<name>.story-track.json`` holds them.
        self.tracks: Dict[str, Dict[str, Any]] = {}

    # -- beats ------------------------------------------------------------------
    def _beat(
        self,
        kind: str,
        body: Dict[str, Any],
        caption: Optional[str],
        title: Optional[str],
        duration: Optional[float],
    ) -> "Story":
        beat: Dict[str, Any] = {kind: _set(body)}
        if caption is not None:
            beat["caption"] = caption
        if title is not None:
            beat["title"] = title
        if duration is not None:
            if duration <= 0:
                raise ValueError("story: duration is a positive relative length")
            beat["duration"] = duration
        self.beats.append(beat)
        return self

    def orbit(
        self,
        turns: Optional[float] = None,
        *,
        from_: Optional[str] = None,
        apart: Optional[bool] = None,
        caption: Optional[str] = None,
        title: Optional[str] = None,
        duration: Optional[float] = None,
    ) -> "Story":
        """Turn the camera ``turns`` times around the model."""
        return self._beat(
            "orbit",
            {"turns": turns, "from": _direction(from_), "apart": apart},
            caption,
            title,
            duration,
        )

    def focus(
        self,
        parts: Union[PartRef, Iterable[PartRef]],
        *,
        from_: Optional[str] = None,
        zoom: Optional[float] = None,
        caption: Optional[str] = None,
        title: Optional[str] = None,
        duration: Optional[float] = None,
    ) -> "Story":
        """Frame ``parts`` (the rest dims)."""
        return self._beat(
            "focus",
            {"parts": _names(parts), "from": _direction(from_), "zoom": zoom},
            caption,
            title,
            duration,
        )

    def explode(
        self,
        groups: Optional[Sequence[Union[PartRef, Iterable[PartRef]]]] = None,
        *,
        distance: Optional[float] = None,
        from_: Optional[str] = None,
        caption: Optional[str] = None,
        title: Optional[str] = None,
        duration: Optional[float] = None,
    ) -> "Story":
        """Pull ``groups`` of parts apart (default: the model's own sub-assemblies and parts)."""
        named = [_names(g) for g in groups] if groups is not None else None
        return self._beat(
            "explode",
            {"groups": named, "distance": distance, "from": _direction(from_)},
            caption,
            title,
            duration,
        )

    def path(
        self,
        through: Union[PartRef, Iterable[PartRef]],
        *,
        from_: Optional[str] = None,
        caption: Optional[str] = None,
        title: Optional[str] = None,
        duration: Optional[float] = None,
    ) -> "Story":
        """Travel the camera through parts, in order."""
        return self._beat(
            "path",
            {"through": _names(through), "from": _direction(from_)},
            caption,
            title,
            duration,
        )

    def move(
        self,
        parts: Union[PartRef, Iterable[PartRef]],
        *,
        range: Optional[
            Tuple[float, float]
        ] = None,  # noqa: A002 - the story field's name
        back: Optional[bool] = None,
        from_: Optional[str] = None,
        caption: Optional[str] = None,
        title: Optional[str] = None,
        duration: Optional[float] = None,
    ) -> "Story":
        """Move the joints that place ``parts`` through ``range`` (degrees or mm), else their limits."""
        body = {**_move_body(parts, range, back), "from": _direction(from_)}
        return self._beat("move", body, caption, title, duration)

    def play(
        self,
        keys: Optional[Sequence[Tuple[float, Dict[PartRef, float]]]] = None,
        *,
        track: Optional[str] = None,
        back: Optional[bool] = None,
        from_: Optional[str] = None,
        caption: Optional[str] = None,
        title: Optional[str] = None,
        duration: Optional[float] = None,
    ) -> "Story":
        """Move several joints together: keyframes ``[(t, {part: value})]`` (degrees or mm) or a recorded ``track``."""
        body = {**_play_body(keys, track, back), "from": _direction(from_)}
        return self._beat("play", body, caption, title, duration)

    def shot(
        self,
        type: str,  # noqa: A002 - the story field's name
        on: Optional[Union[PartRef, Iterable[PartRef]]] = None,
        *,
        to: Optional[Union[PartRef, Iterable[PartRef]]] = None,
        through: Optional[Union[PartRef, Iterable[PartRef]]] = None,
        look: Optional[Union[PartRef, Iterable[PartRef]]] = None,
        from_: Optional[str] = None,
        turn: Optional[float] = None,
        elevation: Optional[Span] = None,
        frame: Optional[Span] = None,
        lens: Optional[Span] = None,
        ease: Optional[str] = None,
        cut: Optional[bool] = None,
        hide: Optional[Union[PartRef, Iterable[PartRef]]] = None,
        ghost: Optional[Union[PartRef, Iterable[PartRef]]] = None,
        fade: Optional[Union[PartRef, Iterable[PartRef]]] = None,
        level: Optional[float] = None,
        build: Optional[Sequence[Union[PartRef, Iterable[PartRef]]]] = None,
        build_from: Optional[str] = None,
        distance: Optional[float] = None,
        each: Optional[bool] = None,
        draw: Optional[bool] = None,
        set: Optional[str] = None,  # noqa: A002 - the story field's name
        clip: Optional[bool] = None,
        move: Optional[Any] = None,
        play: Optional[Union[str, Sequence[Tuple[float, Dict[PartRef, float]]]]] = None,
        back: Optional[bool] = None,
        explode: Optional[
            Union[bool, float, Sequence[Union[PartRef, Iterable[PartRef]]]]
        ] = None,
        caption: Optional[str] = None,
        title: Optional[str] = None,
        seconds: Optional[float] = None,
    ) -> "Story":
        """One camera move: ``type`` is one of :data:`SHOTS`, ``on`` the parts it is about (default: everything).

        * ``to`` (``fly_to``) and ``through`` (``fly_through``): where it goes.
          Each stop of ``through`` is one name or pattern; the camera passes
          the middle of what it matches, so ``"jamb_*"`` is the opening
          between the jambs. The last of several stops is where it arrives.
        * ``look``: parts to look at instead of ``on``.
        * ``from_``, ``turn`` (degrees around the subject), ``elevation``
          (degrees above the horizon).
        * ``frame``: 1 fills the frame with the subject, 2 stands twice as far.
        * ``lens``: focal length in mm (full frame): 24 wide, 50 normal, 100 long.
        * ``elevation``, ``frame`` and ``lens`` take one value or ``(start, end)``.
        * ``ease``: ``soft`` (default), ``linear``, ``in``, ``out``, ``in-out``.
        * ``cut=False`` glides from the beat before instead of cutting.
        * ``hide``: parts not drawn during the shot; ``clip=True`` lets the
          camera pass through parts. ``ghost``: parts that turn see-through;
          ``fade``: parts that fade away.
        * ``level`` (``fly_through``): eye height in mm above the bottom of
          what the camera passes, to walk through doors (1600 is a person).
        * ``build``: put parts together during the shot, step by step: each
          step is a part, a pattern, or a list that arrives together. They
          come from ``build_from`` (``top``, ``below``, ``left``, ``right``,
          ``front``, ``back``, or ``out``: each its own way), ``distance`` ×
          the model's radius away; ``each=True`` brings the parts of a step
          in one by one; ``draw=True`` draws their edges in place, then
          fills them in. Shots in a row that build are one assembly: what a
          later one adds is not there yet.
        * ``set``: film this shot on another set than the story's (``studio``
          or ``sea``).
        * ``move=part`` or ``move=(part, (start, end))``, ``play=keys`` or
          ``play="track"``: the joints move during the shot (``back`` as in
          :meth:`move` and :meth:`play`). ``explode=True`` pulls the model
          apart, as does a distance, or the groups to separate
          (``[["prop*"], ["motor*", "screw*"]]``); ``False`` puts it back
          together.
        """
        if type not in SHOTS:
            raise ValueError(
                f"story: a shot is one of {', '.join(SHOTS)}, not {type!r}"
            )
        if ease is not None and ease not in EASES:
            raise ValueError(f"story: ease is one of {', '.join(EASES)}, not {ease!r}")
        if type == "fly_through" and through is None:
            raise ValueError(
                "story: fly_through needs through=, the openings or parts it passes"
            )
        if type == "fly_to" and (on is None or to is None):
            raise ValueError("story: fly_to needs on= (its start) and to= (its end)")
        if type == "follow" and on is None:
            raise ValueError("story: follow needs on=, the moving part")
        if sum(m is not None for m in (move, play)) > 1:
            raise ValueError(
                "story: a shot takes move or play; play moves several joints together"
            )

        if build_from is not None and build_from not in BUILD_FROM:
            raise ValueError(
                f"story: build_from is one of {', '.join(BUILD_FROM)}, not {build_from!r}"
            )

        if set is not None and set not in SETS:
            raise ValueError(f"story: set is one of {', '.join(SETS)}, not {set!r}")

        def parts(value: Any) -> Optional[List[str]]:
            return None if value is None else _names(value)

        self._beat(
            "shot",
            {
                "type": type,
                "on": parts(on),
                "to": parts(to),
                "through": parts(through),
                "look": parts(look),
                "from": _direction(from_),
                "turn": turn,
                "elevation": _span("elevation", elevation, -85, 85),
                "frame": _span("frame", frame, 0.2, 20),
                "lens": _span("lens", lens, 8, 400),
                "ease": ease,
                "cut": cut,
                "hide": parts(hide),
                "ghost": parts(ghost),
                "fade": parts(fade),
                "level": level,
                "clip": clip,
            },
            None,
            None,
            None,
        )
        beat = self.beats[-1]
        if move is not None:
            what, span = move, None
            if isinstance(move, tuple) and len(move) == 2 and _is_range(move[1]):
                what, span = move
            beat["move"] = _set(_move_body(what, span, back))
        if play is not None:
            is_track = isinstance(play, str)
            beat["play"] = _set(
                _play_body(
                    None if is_track else play,  # type: ignore[arg-type]
                    play if is_track else None,  # type: ignore[arg-type]
                    back,
                )
            )
        if set is not None:
            beat["set"] = set
        if build is not None:
            beat["build"] = _set(
                {
                    "steps": [_names(step) for step in build],
                    "from": build_from,
                    "distance": distance,
                    "each": each,
                    "style": "draw" if draw else None,
                }
            )
        if explode is not None:
            if explode is True or explode is False:
                beat["explode"] = {} if explode else False
            elif isinstance(explode, (int, float)):
                beat["explode"] = {"distance": float(explode)}
            else:
                beat["explode"] = {"groups": [_names(g) for g in explode]}
        if caption is not None:
            beat["caption"] = caption
        if title is not None:
            beat["title"] = title
        if seconds is not None:
            if seconds <= 0:
                raise ValueError("story: seconds is a positive length")
            beat["duration"] = round(seconds / BEAT_SECONDS, 4)
        return self

    # -- motion -----------------------------------------------------------------
    def track(self, name: str, data: Mapping[str, Any]) -> "Story":
        """Add a recorded motion a beat plays with ``play="name"`` (what ``cadbuildr.motion.story_track`` returns)."""
        if not _TRACK_NAME.match(name):
            raise ValueError(
                f"story: a track name is letters, digits, - and _, not {name!r}"
            )
        if data.get("version") != 1 or not data.get("parts"):
            raise ValueError("story: a track is { version: 1, samples, parts }")
        self.tracks[name] = dict(data)
        return self

    def record(
        self,
        name: str,
        build: Callable[[float], Any],
        *,
        samples: int = 13,
        base: Any = None,
    ) -> "Story":
        """Record how a design moves: ``build(t)`` returns it at ``t`` from 0 to 1.

        The design's own code decides every pose, so a linkage, a gear train or
        a door moves as it is built. The story keeps where each part goes, not
        its shape: a part that changes shape along the way (a hose) moves with
        the shape it has in ``base``, the design as shown (default ``build(0)``).
        The player blends between samples, so a slow motion needs few of them::

            story.record("dig", lambda t: Digger(boom=0.6 - 0.5 * t))
            story.shot("arc", play="dig")
            show(Digger(boom=0.6), story=story)
        """
        if not 2 <= samples <= MAX_TRACK_SAMPLES:
            raise ValueError(f"story: record 2 to {MAX_TRACK_SAMPLES} samples")
        poses = [placements(build(i / (samples - 1))) for i in range(samples)]
        start = placements(base) if base is not None else poses[0]
        parts: Dict[str, List[List[float]]] = {}
        for part, at in start.items():
            if not all(part in pose for pose in poses):
                continue
            undo = _undo(at)
            moves = [_column_major(_times(pose[part], undo)) for pose in poses]
            if any(abs(v - i) > 1e-6 for m in moves for v, i in zip(m, _STILL)):
                parts[part] = moves
        if not parts:
            raise ValueError(f"story: nothing moves in {name!r}")
        return self.track(name, {"version": 1, "samples": samples, "parts": parts})

    # -- output -----------------------------------------------------------------
    def to_dict(self) -> Dict[str, Any]:
        doc: Dict[str, Any] = {"version": 1}
        for key in ("entry", "title", "look", "set", "water", "formats"):
            value = getattr(self, key)
            if value is not None:
                doc[key] = value
        doc["beats"] = self.beats
        return doc

    def to_yaml(self) -> str:
        """``cadbuildr/story.yaml`` text: one beat per item, its settings on one line."""
        doc = self.to_dict()
        lines = []
        for key, value in doc.items():
            if key == "beats":
                continue
            lines.append(f"{key}: {_flow(value)}")
        lines.append("beats:" if self.beats else "beats: []")
        for beat in self.beats:
            first = True
            for key, value in beat.items():
                lines.append(f"{'  - ' if first else '    '}{key}: {_flow(value)}")
                first = False
        return "\n".join(lines) + "\n"

    def to_dag(self) -> Dict[str, Any]:
        """The story as ``show(design, story=story)`` sends it: the document and its recorded motions."""
        return {"doc": self.to_dict(), "tracks": self.tracks}

    def save(self, path: Optional[str] = None, *, root: str = ".") -> str:
        """Write the story (default ``cadbuildr/story.yaml`` under ``root``); returns the path written.

        Recorded motions go to ``build/story-tracks/`` (upload them to the commit, never commit them).
        """
        target = path or os.path.join(root, STORY_PATH)
        directory = os.path.dirname(target)
        if directory:
            os.makedirs(directory, exist_ok=True)
        with open(target, "w", encoding="utf-8") as fh:
            fh.write(self.to_yaml())
        for name, data in self.tracks.items():
            folder = os.path.join(root, "build", "story-tracks")
            os.makedirs(folder, exist_ok=True)
            file = os.path.join(folder, f"{name}.story-track.json")
            with open(file, "w", encoding="utf-8") as fh:
                json.dump(data, fh, separators=(",", ":"))
        return target


# ---------------------------------------------------------------------------
# Where the parts of a design are

MAX_TRACK_SAMPLES = 361  # the most the Hub's player reads
_TRACK_NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$")
_STILL = [1.0, 0, 0, 0, 0, 1.0, 0, 0, 0, 0, 1.0, 0, 0, 0, 0, 1.0]

#: A placement: rotation rows and translation (mm).
_Place = Tuple[List[List[float]], List[float]]


def _times(a: _Place, b: _Place) -> _Place:
    (ra, ta), (rb, tb) = a, b
    turn = [
        [sum(ra[i][k] * rb[k][j] for k in range(3)) for j in range(3)] for i in range(3)
    ]
    return turn, [sum(ra[i][k] * tb[k] for k in range(3)) + ta[i] for i in range(3)]


def _undo(a: _Place) -> _Place:
    turn, at = a
    back = [[turn[j][i] for j in range(3)] for i in range(3)]
    return back, [-sum(back[i][k] * at[k] for k in range(3)) for i in range(3)]


def _column_major(a: _Place) -> List[float]:
    turn, at = a
    out = [v for c in range(3) for v in (turn[0][c], turn[1][c], turn[2][c], 0.0)]
    return [round(v, 6) for v in (*out, *at, 1.0)]


def _turn(q: Sequence[float]) -> List[List[float]]:
    w, x, y, z = q
    n = (w * w + x * x + y * y + z * z) ** 0.5 or 1.0
    w, x, y, z = w / n, x / n, y / n, z / n
    return [
        [1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)],
        [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)],
        [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)],
    ]


def placements(design: Any) -> Dict[str, _Place]:
    """Where every part of ``design`` is. Parts that share a name are told apart
    by their order in the design: ``bolt#1``, ``bolt#2``."""
    if isinstance(design, dict):
        dag = design
    else:
        from .dag_utils import show_dag

        dag = show_dag(design)
    nodes, types = dag["DAG"], dag["serializableNodes"]
    known: Dict[str, _Place] = {}

    def frame(node_id: str) -> _Place:
        if node_id not in known:
            node = nodes[node_id]
            values = node["params"]
            here = (_turn(values["quaternion"]), list(values["position"]))
            above = node["deps"].get("top_frame")
            known[node_id] = _times(frame(above), here) if above else here
        return known[node_id]

    found: List[Tuple[str, _Place]] = []
    stack = [dag["rootNodeId"]]
    while stack:
        node = nodes[stack.pop()]
        deps = node["deps"]
        if node["type"] == types.get("AssemblyRoot"):
            stack.extend(deps.get("components") or [])
        elif deps.get("name") and deps.get("frame"):
            found.append((nodes[deps["name"]]["params"]["value"], frame(deps["frame"])))
    count = Counter(name for name, _ in found)
    seen: Counter[str] = Counter()
    out: Dict[str, _Place] = {}
    for name, at in found:
        seen[name] += 1
        out[f"{name}#{seen[name]}" if count[name] > 1 else name] = at
    return out


_PLAIN = re.compile(r"^[A-Za-z_][\w*.\-/]*$")
_RESERVED = {"true", "false", "null", "yes", "no", "on", "off", "y", "n", "~"}


def _flow(value: Any) -> str:
    """A YAML flow value: bare names where they read the same, JSON strings otherwise."""
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return repr(int(value)) if float(value).is_integer() else repr(float(value))
    if isinstance(value, str):
        return (
            value
            if _PLAIN.match(value) and value.lower() not in _RESERVED
            else json.dumps(value, ensure_ascii=False)
        )
    if isinstance(value, dict):
        return (
            "{ " + ", ".join(f"{_flow(k)}: {_flow(v)}" for k, v in value.items()) + " }"
            if value
            else "{}"
        )
    if isinstance(value, (list, tuple)):
        return "[" + ", ".join(_flow(v) for v in value) + "]"
    raise TypeError(f"story: cannot write {value!r}")

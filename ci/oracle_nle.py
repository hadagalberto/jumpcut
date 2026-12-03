#!/usr/bin/env python3
"""Independent NLE oracle for jumpcut's timeline exports.

Reads the OTIO, xmeml (FCP 7 XML) and FCPXML exports with the official
OpenTimelineIO adapters and checks every clip's source range against the
kept spans in jumpcut's JSON export, plus the source start timecode.

Only `opentimelineio` (and its adapter plugins) is imported: nothing from
jumpcut. The SMPTE timecode arithmetic is written out here.

Usage: oracle_nle.py DIR NAME [NAME ...]
Each NAME needs DIR/NAME.json, NAME.otio, NAME.xml and NAME.fcpxml.
"""

import sys
from fractions import Fraction
from pathlib import Path

import json
import opentimelineio as otio


def seconds(text):
    """Parses jumpcut's exact `N/Ds` seconds."""
    return Fraction(text.removesuffix("s"))


def label_frames(label, nominal, drop):
    """SMPTE 12M label to elapsed frames. Drop-frame skips 2 labels (4 at
    59.94) at the start of each minute except every tenth."""
    hours, minutes, secs, frames = (int(part) for part in label.replace(";", ":").split(":"))
    total_minutes = hours * 60 + minutes
    index = (total_minutes * 60 + secs) * nominal + frames
    if drop:
        index -= (nominal // 15) * (total_minutes - total_minutes // 10)
    return index


def expected_clips(export):
    rate = Fraction(export["frame_rate"])
    nominal = round(rate)
    label = export.get("source_timecode")
    offset = label_frames(label, nominal, export["drop_frame"] and ";" in label) if label else 0
    clips = []
    for edit in export["edits"]:
        if edit["kind"] != "keep":
            continue
        start = seconds(edit["source_start"]) * rate
        duration = seconds(edit["source_duration"]) * rate
        assert start.denominator == 1 and duration.denominator == 1, f"{edit} is not frame aligned"
        clips.append((offset + int(start), int(duration)))
    return rate, clips


def timeline(path, adapter):
    result = otio.adapters.read_from_file(str(path), adapter_name=adapter)
    if isinstance(result, otio.schema.Timeline):
        return result
    timelines = list(result.find_children(descended_from_type=otio.schema.Timeline))
    assert len(timelines) == 1, f"{path}: expected one timeline, found {len(timelines)}"
    return timelines[0]


def check(path, adapter, rate, clips, exact, kinds):
    """Compares every clip of every track of `kinds` with `clips`.

    `exact`: source ranges must equal the expected frames (0-frame
    tolerance). Otherwise they must agree within one frame in seconds; see
    the FCPXML note in main().
    """
    found = timeline(path, adapter)
    frame = 1 / Fraction(rate)
    failures = []
    for kind in kinds:
        tracks = [track for track in found.tracks if track.kind == kind]
        if not tracks:
            failures.append(f"{path} ({adapter}): no {kind} track")
            continue
        for track in tracks:
            actual = list(track.find_clips())
            if len(actual) != len(clips):
                failures.append(
                    f"{path} ({adapter}) {kind}: {len(actual)} clips, expected {len(clips)}"
                )
                continue
            for index, (clip, (start, duration)) in enumerate(zip(actual, clips)):
                source = clip.source_range
                if exact:
                    got = (
                        source.start_time.value_rescaled_to(float(rate)),
                        source.duration.value_rescaled_to(float(rate)),
                    )
                    ok = abs(got[0] - start) < 1e-6 and abs(got[1] - duration) < 1e-6
                else:
                    got = (source.start_time.to_seconds(), source.duration.to_seconds())
                    ok = abs(Fraction(got[0]) - start * frame) <= frame and abs(
                        Fraction(got[1]) - duration * frame
                    ) <= frame
                if not ok:
                    failures.append(
                        f"{path} ({adapter}) {kind} clip {index}: got {got}, "
                        f"expected start {start} duration {duration} frames at {float(rate):.5f}"
                    )
    return failures


def main():
    directory = Path(sys.argv[1])
    names = sys.argv[2:]
    assert names, __doc__
    failures = []
    for name in names:
        export = json.loads((directory / f"{name}.json").read_text(encoding="utf-8"))
        rate, clips = expected_clips(export)
        assert clips, f"{name}: no kept spans"
        integral = rate.denominator == 1
        print(f"{name}: {len(clips)} clips at {rate} fps, first source frame {clips[0][0]}")
        failures += check(directory / f"{name}.otio", "otio_json", rate, clips, True, ["Video", "Audio"])
        failures += check(directory / f"{name}.xml", "fcp_xml", rate, clips, True, ["Video", "Audio"])
        # otio-fcpx-xml-adapter 1.0.0 truncates frame rates to integers
        # (`int(float(rate) / float(total))` in fcpx_xml.py), so at NTSC rates
        # it cannot represent the timeline exactly. FCPXML is checked exactly
        # at integer rates and within one frame otherwise.
        failures += check(directory / f"{name}.fcpxml", "fcpx_xml", rate, clips, integral, ["Video"])
    for failure in failures:
        print("FAIL:", failure)
    if failures:
        sys.exit(1)
    print("all NLE timelines match the JSON export")


if __name__ == "__main__":
    main()

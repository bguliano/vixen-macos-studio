#!/usr/bin/env python3
"""Beat and onset detection benchmark for music_rhythm (B125).

Scores Studio's beat, downbeat and onset detection against the reference annotations in studio/benchmark/beats/*.json,
so a detector change can be judged by numbers instead of by ear. Each reference is either a real song from the show
copy's Media (the annotation holds beat and downbeat times only, never audio) or a synthetic track this script renders
with an exactly known grid.

Usage:
  scripts/studio_beat_benchmark.py [--detector default] [--detector-args '{"option": value}'] [--songs id,id]
                                   [--json out.json] [--compare studio/benchmark/baseline-default.json] [--markdown]
                                   [--beat-checks]
  scripts/studio_beat_benchmark.py --self-test

The detector is music_rhythm, run by the vixen-studio-mcp helper (--mcp, $VIXEN_STUDIO_MCP, or target/debug from
`cargo build -p studio-mcp`, in a worktree its lane's target/lane-<n>/debug) on a throwaway profile under target/
whose Media links to the show copy's songs (--media, default target/show-copy/Media; never written). --detector picks
a preset from PRESETS, --detector-args adds music_rhythm arguments on top (an opt-in detector option, say), so two
detectors score side by side; --compare prints the change against an earlier --json run.

Per song: beat F-measure (one-to-one matches within +-70 ms), the best F at another metrical level (double, half or
off-beat: a tempo-octave or phase error shows as a low F with a high best F), the median and interquartile spread of
matched beats' offset (detected minus reference), and downbeat accuracy (reference downbeats with a detected downbeat
within 70 ms). Per band (low/mid/high onsets): the share of onsets within 8 ms of the reference 16th grid with the
median and spread of their offset to the nearest 16th, picks per minute in the band's quiet stretches (false picks),
and on synthetic tracks the onset F-measure against the rendered hits (within 25 ms). --beat-checks also scores
music_rhythm's per-bar beat checks (B126): whether each bar's phase verdict and tempo-octave hint match what the
reference says about that bar's tracked beats. Standard library only.
"""
import argparse
import json
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import wave
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REFERENCES = ROOT / "studio" / "benchmark" / "beats"
BANDS = ("low", "mid", "high")
BEAT_WINDOW_MS = 70.0
GRID_WINDOW_MS = 8.0
ONSET_WINDOW_MS = 25.0

# Detector presets: extra music_rhythm arguments. Add an opt-in detector's switch here once it exists, so
# `--detector <name>` scores it against the default's baseline.
PRESETS = {
    "default": {},  # beatMode checked since B131
    "classic": {"beatMode": "classic"},  # the default before B131 (baseline-default.json)
    "aligned": {"onsetMode": "aligned"},  # B92: attack-timed low band, quiet gate, beats and onsets onto the 16th grid
    "checked": {"beatMode": "checked"},  # B129: kick-checked beat phase, fresh bar count at tempo changes, fills, beat lag
    "checked-aligned": {"beatMode": "checked", "onsetMode": "aligned"},  # B129 + B92 together
}


# ---------------------------------------------------------------------------------------------------------------------
# Scoring


def match(detected, reference, window):
    """One-to-one matches (detected, reference) within window ms, closest pairs first. Both lists sorted."""
    pairs = []
    j = 0
    for i, d in enumerate(detected):
        while j < len(reference) and reference[j] < d - window:
            j += 1
        k = j
        while k < len(reference) and reference[k] <= d + window:
            pairs.append((abs(d - reference[k]), i, k))
            k += 1
    pairs.sort()
    used_d, used_r, out = set(), set(), []
    for _, i, k in pairs:
        if i not in used_d and k not in used_r:
            used_d.add(i)
            used_r.add(k)
            out.append((detected[i], reference[k]))
    out.sort()
    return out


def f_measure(detected, reference, window):
    if not detected or not reference:
        return 0.0, 0.0, 0.0, []
    m = match(detected, reference, window)
    p, r = len(m) / len(detected), len(m) / len(reference)
    return (0.0 if p + r == 0 else 2 * p * r / (p + r)), p, r, m


def percentile(values, q):
    if not values:
        return None
    s = sorted(values)
    x = (len(s) - 1) * q
    lo = int(math.floor(x))
    hi = min(lo + 1, len(s) - 1)
    return s[lo] + (s[hi] - s[lo]) * (x - lo)


def spread(values):
    """Median and interquartile range, or (None, None)."""
    if not values:
        return None, None
    return percentile(values, 0.5), percentile(values, 0.75) - percentile(values, 0.25)


def metrical_variants(beats):
    """The reference at other metrical levels: double, both halves and the off-beat."""
    mids = [(a + b) / 2 for a, b in zip(beats, beats[1:])]
    return {
        "double": sorted(beats + mids),
        "half": beats[0::2],
        "half-odd": beats[1::2],
        "offbeat": mids,
    }


def sixteenths(beats):
    """The 16th grid: each reference beat split in four."""
    grid = []
    for a, b in zip(beats, beats[1:]):
        grid.extend(a + (b - a) * k / 4 for k in range(4))
    if beats:
        grid.append(beats[-1])
    return grid


def nearest_offset(t, grid):
    """Signed offset from the nearest grid point (grid sorted)."""
    lo, hi = 0, len(grid)
    while lo < hi:
        mid = (lo + hi) // 2
        if grid[mid] < t:
            lo = mid + 1
        else:
            hi = mid
    best = None
    for k in (lo - 1, lo):
        if 0 <= k < len(grid):
            d = t - grid[k]
            if best is None or abs(d) < abs(best):
                best = d
    return best


def inside(t, ranges):
    return any(a <= t < b for a, b in ranges)


def expected_downbeats(ref):
    """Reference downbeats: every Nth beat from a first index, or checkpoints that hold a bar phase for some bars."""
    beats, spec = ref["beats"], ref.get("downbeats")
    if not spec:
        return [], False
    if "every" in spec:
        return beats[spec.get("first", 0)::spec["every"]], True
    out = []
    for cp in spec.get("checkpoints", []):
        out.extend(beats[cp["beat"] + 4 * k] for k in range(cp.get("bars", 4)) if cp["beat"] + 4 * k < len(beats))
    return sorted(set(out)), False


def score(ref, result, min_strength=0.0):
    """Scores one music_rhythm result against one reference. Returns a dict of metrics (None where not applicable)."""
    lo, hi = ref["rangeMs"]
    margin = BEAT_WINDOW_MS / 2
    keep = lambda t: lo - margin <= t < hi + margin
    bars = result.get("bars", [])
    detected = sorted(t for b in bars for t in b["beatsMs"] if keep(t))
    downbeats = sorted(b["downbeatMs"] for b in bars if keep(b["downbeatMs"]))
    beats = [t for t in ref["beats"] if lo <= t < hi]
    f, p, r, m = f_measure(detected, beats, BEAT_WINDOW_MS)
    offsets = [d - b for d, b in m]
    med, iqr = spread(offsets)
    levels = {name: f_measure(detected, v, BEAT_WINDOW_MS)[0] for name, v in metrical_variants(beats).items()}
    best_level = max(levels, key=levels.get)
    out = {
        "beatF": f, "beatPrecision": p, "beatRecall": r, "beatOffsetMedianMs": med, "beatOffsetIqrMs": iqr,
        "beats": len(beats), "detectedBeats": len(detected),
        "otherLevelF": levels[best_level], "otherLevel": best_level,
        "tempoBpm": (60000.0 * (len(detected) - 1) / (detected[-1] - detected[0])) if len(detected) > 1 else None,
    }
    want, full = expected_downbeats(dict(ref, beats=ref["beats"]))
    want = [t for t in want if lo <= t < hi]
    if want:
        hits = match(downbeats, want, BEAT_WINDOW_MS)
        out["downbeatAccuracy"] = len(hits) / len(want)
        out["downbeatPrecision"] = (len(hits) / len(downbeats) if downbeats else 0.0) if full else None
        out["downbeatsChecked"] = len(want)
    else:
        out["downbeatAccuracy"] = out["downbeatPrecision"] = None
        out["downbeatsChecked"] = 0
    grid = sixteenths(beats)
    quiet = ref.get("quiet", {})
    bands = {}
    for band in BANDS:
        onsets = [o[0] for o in result.get("onsets", {}).get(band, []) if o[1] >= min_strength]
        q = quiet.get(band, []) + quiet.get("all", [])
        quiet_ms = sum(b - a for a, b in merge(q))
        in_quiet = [t for t in onsets if inside(t, q)]
        scored = [t for t in onsets if lo <= t < hi and not inside(t, q)]
        offs = [nearest_offset(t, grid) for t in scored] if grid else []
        near = [o for o in offs if abs(o) <= GRID_WINDOW_MS]
        gmed, giqr = spread([o for o in offs if abs(o) <= 30.0])
        row = {
            "onsets": len(scored),
            "grid16Share": (len(near) / len(offs)) if offs else None,
            "gridOffsetMedianMs": gmed, "gridOffsetIqrMs": giqr,
            "quietPicks": len(in_quiet), "quietSeconds": quiet_ms / 1000.0,
            "quietPicksPerMin": (len(in_quiet) / (quiet_ms / 60000.0)) if quiet_ms > 0 else None,
        }
        truth = ref.get("onsets", {}).get(band)
        if truth is not None:
            # Recall: the band's own hits found. Precision: picks on any rendered hit (a hat's attack reaches into mid
            # too, and that pick is real), so only picks on nothing count against it.
            picks = sorted(o for o in onsets if lo <= o < hi)
            own = [t for t in truth if lo <= t < hi]
            found = match(picks, own, ONSET_WINDOW_MS)
            real = match(picks, [t for t in ref.get("hits", truth) if lo - ONSET_WINDOW_MS <= t < hi], ONSET_WINDOW_MS)
            tp = len(real) / len(picks) if picks else 0.0
            tr = len(found) / len(own) if own else 0.0
            row.update({"onsetF": 0.0 if tp + tr == 0 else 2 * tp * tr / (tp + tr), "onsetPrecision": tp, "onsetRecall": tr,
                        "onsetOffsetMedianMs": spread([d - t for d, t in found])[0]})
        bands[band] = row
    out["bands"] = bands
    return out


def check_truth(bar, next_downbeat, beats):
    """What a bar's beat checks (B126) should say, from the reference beats around it: the tempo octave (how many times
    faster the reference beat is than the bar's tracked one: 0.5, 1 or 2) and, at the right octave, the phase ("on" when
    the tracked beats sit within a fifth of a beat of reference beats, "off" when they sit 30-50% away). None if unclear."""
    tracked = bar["beatsMs"] + [next_downbeat]
    if len(tracked) < 3:
        return None, None
    period = percentile([b - a for a, b in zip(tracked, tracked[1:])], 0.5)
    near = [t for t in beats if tracked[0] - 2000.0 <= t <= tracked[-1] + 2000.0]
    if len(near) < 3 or not period:
        return None, None
    ratio = period / percentile([b - a for a, b in zip(near, near[1:])], 0.5)
    octave = next((o for o in (0.5, 1.0, 2.0) if abs(ratio / o - 1.0) <= 0.2), None)
    if octave != 1.0:
        return octave, None
    phi = percentile([abs(nearest_offset(t, near)) / period for t in bar["beatsMs"]], 0.5)
    return octave, "on" if phi <= 0.2 else "off" if phi >= 0.3 else None


def score_checks(ref, result):
    """Scores music_rhythm's per-bar beat checks (beatChecks: true, B126) against the reference: how often the phase
    verdict (on/off) and the octave hint (0.5/1/2) are given and right, and whether the bars that really are off-beat
    or at the wrong tempo octave get flagged."""
    lo, hi = ref["rangeMs"]
    bars = result.get("bars", [])
    beats = ref["beats"]
    c = {"bars": 0, "phaseKnown": 0, "phaseCalled": 0, "phaseRight": 0, "offBars": 0, "offFlagged": 0,
         "octaveKnown": 0, "octaveHinted": 0, "octaveRight": 0, "wrongOctaveBars": 0, "wrongOctaveFlagged": 0}
    for i, bar in enumerate(bars):
        if not lo <= bar["downbeatMs"] < hi or "checks" not in bar:
            continue
        end = bars[i + 1]["downbeatMs"] if i + 1 < len(bars) else bar["downbeatMs"] + bar["lengthMs"]
        octave, phase = check_truth(bar, end, beats)
        checks = bar["checks"]
        c["bars"] += 1
        if phase:
            c["phaseKnown"] += 1
            if checks["phase"] in ("on", "off"):
                c["phaseCalled"] += 1
                c["phaseRight"] += checks["phase"] == phase
            if phase == "off":
                c["offBars"] += 1
                c["offFlagged"] += checks["phase"] == "off"
        if octave:
            c["octaveKnown"] += 1
            if checks["octaveHint"] is not None:
                c["octaveHinted"] += 1
                c["octaveRight"] += checks["octaveHint"] == octave
            if octave != 1.0:
                c["wrongOctaveBars"] += 1
                c["wrongOctaveFlagged"] += checks["octaveHint"] == octave
    ratio = lambda a, b: c[a] / c[b] if c[b] else None
    c.update({"phaseAccuracy": ratio("phaseRight", "phaseCalled"), "phaseCoverage": ratio("phaseCalled", "phaseKnown"),
              "offRecall": ratio("offFlagged", "offBars"), "octaveAccuracy": ratio("octaveRight", "octaveHinted"),
              "wrongOctaveRecall": ratio("wrongOctaveFlagged", "wrongOctaveBars")})
    return c


def merge(ranges):
    out = []
    for a, b in sorted(ranges):
        if out and a <= out[-1][1]:
            out[-1][1] = max(out[-1][1], b)
        else:
            out.append([a, b])
    return out


# ---------------------------------------------------------------------------------------------------------------------
# Synthetic tracks: rendered from the annotation's "synthetic" spec, with every beat, downbeat and hit known exactly.

INSTRUMENT_BANDS = {"kick": ["low"], "bass": ["low"], "snare": ["mid", "high"], "hat": ["high"], "pluck": ["mid"]}


class Noise:
    def __init__(self, seed):
        self.state = seed & 0xFFFFFFFF

    def __call__(self):
        self.state = (self.state * 1103515245 + 12345) & 0xFFFFFFFF
        return (self.state >> 8) / float(1 << 24) * 2.0 - 1.0


def render(spec):
    """Renders a synthetic spec. Returns (samples, sample rate, reference dict with beats, downbeats, onsets, quiet).

    spec: {"sampleRate", "seed", "leadMs", "tailMs", "patterns": {name: {instrument: 16-char slot string, "pad": bool,
    "gain": dB}}, "parts": [{"pattern", "bars", "bpm"}]}. Slots: x = hit, . = none. Instruments: kick (pitch-swept sine
    under 200 Hz, 2 ms attack), bass (110 Hz with a 30 ms swell, a sidechain-style off-beat bass), snare (noise burst),
    hat (differenced noise, above 2 kHz), pluck (a 440/554/659 Hz chord with a 15 ms attack, a ballad's piano). pad is
    a held 220/330 Hz chord with no attack, so a part with only the pad is quiet in every band but mid.
    """
    sr = spec.get("sampleRate", 22050)
    noise = Noise(spec.get("seed", 7))
    lead, tail = spec.get("leadMs", 500.0), spec.get("tailMs", 1500.0)
    total = lead + tail + sum(p["bars"] * 4 * 60000.0 / p["bpm"] for p in spec["parts"])
    out = [0.0] * int(total / 1000.0 * sr)
    at = lambda ms: int(round(ms / 1000.0 * sr))
    beats, onsets, hits = [], {b: [] for b in BANDS}, []
    busy = {b: [] for b in BANDS}
    two_pi = 2.0 * math.pi

    def add(start_ms, length_ms, fn, fade_ms=10.0):
        # Every sound ends with a short fade, so cutting it off adds no click (no attack the reference doesn't list).
        s, n, fade = at(start_ms), at(length_ms), max(1, at(fade_ms))
        for i in range(min(n, len(out) - s)):
            out[s + i] += fn(i / sr) * min(1.0, (n - i) / fade)

    t = lead
    for part in spec["parts"]:
        pattern = spec["patterns"][part["pattern"]]
        gain = 10 ** (pattern.get("gain", 0.0) / 20.0)
        beat = 60000.0 / part["bpm"]
        start = t
        for _ in range(part["bars"]):
            for b in range(4):
                beats.append(t + b * beat)
            for slot in range(16):
                when = t + slot * beat / 4
                for inst, slots in pattern.items():
                    if inst not in INSTRUMENT_BANDS or slots[slot] != "x":
                        continue
                    hits.append(when)
                    for band in INSTRUMENT_BANDS[inst]:
                        onsets[band].append(when)
                    if inst == "kick":
                        phase = [0.0]

                        def kick(x, phase=phase):
                            f = 50.0 + 100.0 * math.exp(-x / 0.03)
                            phase[0] += two_pi * f / sr
                            return gain * 0.7 * min(1.0, x / 0.002) * math.exp(-x / 0.09) * math.sin(phase[0])
                        add(when, 250.0, kick)
                    elif inst == "bass":
                        add(when, beat / 2, lambda x: gain * 0.35 * min(1.0, x / 0.03) * math.exp(-x / 0.25) * math.sin(two_pi * 110.0 * x))
                    elif inst == "snare":
                        add(when, 150.0, lambda x: gain * 0.35 * math.exp(-x / 0.04) * (noise() + 0.6 * math.sin(two_pi * 190.0 * x)))
                    elif inst == "hat":
                        last = [0.0]

                        def hat(x, last=last):
                            v = noise()
                            d, last[0] = v - last[0], v
                            return gain * 0.25 * math.exp(-x / 0.015) * d
                        add(when, 60.0, hat)
                    elif inst == "pluck":
                        add(when, beat, lambda x: gain * 0.12 * min(1.0, x / 0.015) * math.exp(-x / 0.4)
                            * sum(math.sin(two_pi * f * x) for f in (440.0, 554.37, 659.25)))
            t += 4 * beat
        if pattern.get("pad"):
            # Swells in and out over 300 ms: no attack.
            add(start, t - start, lambda x: gain * 0.05 * min(1.0, x / 0.3) * (math.sin(two_pi * 220.0 * x) + math.sin(two_pi * 330.0 * x)), 300.0)
        # A band is quiet in a part when nothing in it plays (from 300 ms in, past the last part's tails).
        for band in BANDS:
            plays = any(band in INSTRUMENT_BANDS[i] and "x" in s for i, s in pattern.items() if i in INSTRUMENT_BANDS)
            if band == "mid" and pattern.get("pad"):
                plays = True
            if plays:
                busy[band].append((start, t))
    quiet = {}
    edges = [(0.0, lead), (t + 300.0, total)]
    for band in BANDS:
        gaps = list(edges)
        cursor = lead
        for a, b in merge(busy[band]):
            if a - cursor > 1000.0:
                gaps.append((cursor + 300.0, a))
            cursor = max(cursor, b)
        if t - cursor > 1000.0:
            gaps.append((cursor + 300.0, t))
        quiet[band] = [[round(a, 1), round(b, 1)] for a, b in sorted(gaps) if b - a >= 500.0]
    peak = max(1e-9, max(abs(v) for v in out))
    samples = [v * 0.9 / peak for v in out]
    ref = {"beats": beats, "rangeMs": [lead, t], "downbeats": {"first": 0, "every": 4},
           "onsets": {b: sorted(set(v)) for b, v in onsets.items()}, "hits": sorted(set(hits)), "quiet": quiet}
    return samples, sr, ref


def write_wav(path, samples, sr):
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(sr)
        w.writeframes(b"".join(struct.pack("<h", int(max(-1.0, min(1.0, v)) * 32767)) for v in samples))


# ---------------------------------------------------------------------------------------------------------------------
# Running the detector


class Helper:
    """vixen-studio-mcp on a profile, over stdio JSON-RPC."""

    def __init__(self, exe, profile):
        self.process = subprocess.Popen([str(exe), "--profile", str(profile)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        text=True, env=dict(os.environ, VIXEN_MUTE="1"))
        self.next = 0
        self.request("initialize", {"protocolVersion": "2024-11-05", "clientInfo": {}, "capabilities": {}})

    def request(self, method, params):
        self.next += 1
        self.process.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}) + "\n")
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            raise RuntimeError("vixen-studio-mcp exited")
        reply = json.loads(line)
        if "error" in reply:
            raise RuntimeError(reply["error"].get("message", "request failed"))
        return reply["result"]

    def call(self, tool, arguments):
        result = self.request("tools/call", {"name": tool, "arguments": arguments})
        text = result["content"][0]["text"]
        if result.get("isError"):
            raise RuntimeError(text)
        return json.loads(text)

    def close(self):
        self.process.stdin.close()
        self.process.wait()


def cargo_dir(key, env):
    """$<env>, or a local .cargo/config.toml's <key>. Read, not asked of cargo: any cargo run rewrites Cargo.lock
    without its Studio markers."""
    if os.environ.get(env):
        return Path(os.environ[env])
    config = ROOT / ".cargo" / "config.toml"
    if config.exists():
        for line in config.read_text().splitlines():
            name, _, value = line.partition("=")
            if name.strip() == key and value.strip().startswith('"'):
                return (ROOT / value.strip().strip('"')).resolve()
    return None


def target_dir():
    """Where Cargo puts built executables: $CARGO_TARGET_DIR, target-dir (a worktree's own lane in the bay's target),
    or target/."""
    return cargo_dir("target-dir", "CARGO_TARGET_DIR") or ROOT / "target"


def shared_dir():
    """The target folder that holds show-copy and scratch: a worktree's build-dir (the bay's target), else target_dir()."""
    return cargo_dir("build-dir", "CARGO_BUILD_BUILD_DIR") or target_dir()


def load_references(only=None):
    refs = []
    for path in sorted(REFERENCES.glob("*.json")):
        ref = json.loads(path.read_text())
        ref.setdefault("id", path.stem)
        if only and ref["id"] not in only:
            continue
        refs.append(ref)
    return refs


def run(args):
    detector_args = dict(PRESETS[args.detector])
    if args.detector_args:
        detector_args.update(json.loads(args.detector_args))
    if args.beat_checks:
        detector_args["beatChecks"] = True
    target = shared_dir()
    exe = Path(args.mcp or os.environ.get("VIXEN_STUDIO_MCP") or target_dir() / "debug" / "vixen-studio-mcp")
    if not exe.exists():
        sys.exit(f"No vixen-studio-mcp at {exe}: build it (cargo build -p studio-mcp) or pass --mcp")
    media = Path(args.media) if args.media else target / "show-copy" / "Media"
    refs = load_references(set(args.songs.split(",")) if args.songs else None)
    work = Path(tempfile.mkdtemp(prefix="beat-benchmark-", dir=target if target.exists() else None))
    results = {"detector": args.detector, "detectorArgs": detector_args, "songs": {}}
    try:
        (work / "Media").mkdir()
        helper = Helper(exe, work)
        try:
            for ref in refs:
                if "synthetic" in ref:
                    samples, sr, exact = render(ref["synthetic"])
                    name = ref["id"] + ".wav"
                    write_wav(work / "Media" / name, samples, sr)
                    ref = dict(ref, **exact)
                else:
                    name = ref["media"]
                    source = media / name
                    if not source.exists():
                        print(f"skipped {ref['id']}: {name} is not in {media}", file=sys.stderr)
                        continue
                    os.symlink(source.resolve(), work / "Media" / name)
                rhythm = helper.call("music_rhythm", dict({"media": name, "include": ["bars", "onsets"]}, **detector_args))
                row = score(ref, rhythm, args.min_strength)
                if detector_args.get("beatChecks"):
                    row["checks"] = score_checks(ref, rhythm)
                row["kind"] = "synthetic" if "synthetic" in ref else "real"
                row["confidence"] = ref.get("confidence", "exact" if "synthetic" in ref else "unknown")
                results["songs"][ref["id"]] = row
                print(f"scored {ref['id']}", file=sys.stderr)
        finally:
            helper.close()
    finally:
        shutil.rmtree(work, ignore_errors=True)
    return results


# ---------------------------------------------------------------------------------------------------------------------
# Reporting


def fmt(v, kind="f"):
    if v is None:
        return "–"
    if kind == "%":
        return f"{100 * v:.0f}%"
    if kind == "ms":
        return f"{v:+.1f}"
    if kind == "i":
        return f"{v:.1f}"
    return f"{v:.2f}"


def markdown(results, compare=None):
    lines = [f"Detector: `{results['detector']}` {json.dumps(results['detectorArgs'])}", "",
             "| Song | Ref | Beat F | P / R | Other level F | Offset median (IQR) ms | Tempo | Downbeats |",
             "|---|---|---|---|---|---|---|---|"]
    for sid, r in results["songs"].items():
        base = (compare or {}).get("songs", {}).get(sid)
        delta = lambda key: (f" ({r[key] - base[key]:+.2f})" if base and r.get(key) is not None and base.get(key) is not None else "")
        lines.append(
            f"| {sid} | {r['kind']}, {r['confidence'].split(' (')[0]} | {fmt(r['beatF'])}{delta('beatF')} | {fmt(r['beatPrecision'])} / {fmt(r['beatRecall'])} "
            f"| {fmt(r['otherLevelF'])} {r['otherLevel']} | {fmt(r['beatOffsetMedianMs'], 'ms')} ({fmt(r['beatOffsetIqrMs'], 'i')}) "
            f"| {fmt(r['tempoBpm'], 'i')} | {fmt(r['downbeatAccuracy'], '%')}{delta('downbeatAccuracy')} of {r['downbeatsChecked']} |")
    lines += ["", "| Song | Band | Onsets | Within 8 ms of 16th | Grid offset median (IQR) ms | Quiet picks /min (n, s) | Onset F (P / R, offset), synthetic |",
              "|---|---|---|---|---|---|---|"]
    for sid, r in results["songs"].items():
        base = (compare or {}).get("songs", {}).get(sid, {}).get("bands", {})
        for band in BANDS:
            b = r["bands"][band]
            bb = base.get(band)
            d = f" ({100 * (b['grid16Share'] - bb['grid16Share']):+.0f})" if bb and b["grid16Share"] is not None and bb.get("grid16Share") is not None else ""
            quiet = f"{fmt(b['quietPicksPerMin'], 'i')} ({b['quietPicks']}, {b['quietSeconds']:.0f})" if b["quietSeconds"] else "–"
            onset = f"{fmt(b['onsetF'])} ({fmt(b['onsetPrecision'])} / {fmt(b['onsetRecall'])}, {fmt(b['onsetOffsetMedianMs'], 'ms')} ms)" if "onsetF" in b else "–"
            lines.append(f"| {sid} | {band} | {b['onsets']} | {fmt(b['grid16Share'], '%')}{d} | {fmt(b['gridOffsetMedianMs'], 'ms')} ({fmt(b['gridOffsetIqrMs'], 'i')}) | {quiet} | {onset} |")
    checked = {sid: r["checks"] for sid, r in results["songs"].items() if "checks" in r}
    if checked:
        lines += ["", "Beat checks (`beatChecks`, B126), per bar against the reference:", "",
                  "| Song | Bars | Phase called (of known) | Phase right | Off-beat bars flagged | Octave hinted (of known) | Octave right | Wrong-octave bars flagged |",
                  "|---|---|---|---|---|---|---|---|"]
        for sid, c in checked.items():
            base = (compare or {}).get("songs", {}).get(sid, {}).get("checks")
            d = lambda key: (f" ({100 * (c[key] - base[key]):+.0f})" if base and c.get(key) is not None and base.get(key) is not None else "")
            lines.append(
                f"| {sid} | {c['bars']} | {c['phaseCalled']} of {c['phaseKnown']} | {fmt(c['phaseAccuracy'], '%')}{d('phaseAccuracy')} "
                f"| {c['offFlagged']} of {c['offBars']} | {c['octaveHinted']} of {c['octaveKnown']} | {fmt(c['octaveAccuracy'], '%')}{d('octaveAccuracy')} "
                f"| {c['wrongOctaveFlagged']} of {c['wrongOctaveBars']} |")
    return "\n".join(lines)


# ---------------------------------------------------------------------------------------------------------------------
# Self-test: the scoring arithmetic and the synthetic renderer, without the detector.


def self_test():
    beats = [1000.0 + 500.0 * i for i in range(40)]
    assert f_measure(beats, beats, 70)[0] == 1.0
    shifted = [b + 50 for b in beats]
    f, p, r, m = f_measure(shifted, beats, 70)
    assert f == 1.0 and spread([d - b for d, b in m]) == (50.0, 0.0)
    assert f_measure([b + 80 for b in beats], beats, 70)[0] == 0.0
    double = metrical_variants(beats)["double"]
    p = 40 / 79  # twice the beats: every reference matched, half the detections spare
    assert abs(f_measure(double, beats, 70)[0] - 2 * p / (p + 1)) < 1e-9
    assert f_measure(double, metrical_variants(beats)["double"], 70)[0] == 1.0
    offbeat = metrical_variants(beats)["offbeat"]
    assert f_measure(offbeat, beats, 70)[0] == 0.0
    # One detection can't match two references.
    assert len(match([1000.0], [990.0, 1010.0], 70)) == 1
    grid = sixteenths([0.0, 500.0, 1000.0])
    assert grid == [0.0, 125.0, 250.0, 375.0, 500.0, 625.0, 750.0, 875.0, 1000.0]
    assert nearest_offset(130.0, grid) == 5.0 and nearest_offset(118.0, grid) == -7.0
    assert merge([[0, 5], [3, 8], [10, 12]]) == [[0, 8], [10, 12]]
    ref = {"beats": beats, "rangeMs": [1000.0, 21000.0], "downbeats": {"first": 0, "every": 4},
           "quiet": {"low": [[5000.0, 7000.0]]}, "onsets": {"low": beats}}
    bars = [{"downbeatMs": beats[i], "beatsMs": beats[i:i + 4]} for i in range(0, 40, 4)]
    result = {"bars": bars, "onsets": {"low": [[t + 3, 1.0] for t in beats] + [[5100.0, 0.5], [6200.0, 0.5]],
                                       "mid": [[t + 62.5, 1.0] for t in beats], "high": []}}
    s = score(ref, result)
    assert s["beatF"] == 1.0 and s["downbeatAccuracy"] == 1.0 and s["downbeatPrecision"] == 1.0, s
    low, mid = s["bands"]["low"], s["bands"]["mid"]
    assert low["grid16Share"] == 1.0 and low["gridOffsetMedianMs"] == 3.0 and low["quietPicks"] >= 2, low
    assert mid["grid16Share"] == 0.0 and s["bands"]["high"]["grid16Share"] is None, mid
    # Beat checks: right phase and octave, the off-beat, and a tracker at double tempo.
    def checked(bars, phase, hint):
        return {"bars": [dict(b, lengthMs=2000.0, checks={"phase": phase, "octaveHint": hint}) for b in bars]}
    c = score_checks(ref, checked(bars, "on", 1.0))
    assert c["phaseKnown"] == c["phaseRight"] == 10 and c["octaveAccuracy"] == 1.0 and c["offBars"] == 0, c
    off = [{"downbeatMs": b["downbeatMs"] + 250.0, "beatsMs": [t + 250.0 for t in b["beatsMs"]]} for b in bars]
    c = score_checks(ref, checked(off, "on", 2.0))
    assert c["offBars"] == 10 and c["offFlagged"] == 0 and c["phaseAccuracy"] == 0.0 and c["octaveAccuracy"] == 0.0, c
    fast = [{"downbeatMs": beats[0] + 1000.0 * i, "beatsMs": [beats[0] + 1000.0 * i + 250.0 * k for k in range(4)]} for i in range(19)]
    c = score_checks(ref, checked(fast, "unclear", 0.5))
    assert c["wrongOctaveBars"] == c["wrongOctaveFlagged"] == 19 and c["phaseKnown"] == 0, c
    # Bars a beat late: every beat matches, no downbeat does.
    late = {"bars": [{"downbeatMs": beats[i + 1], "beatsMs": beats[i + 1:i + 5]} for i in range(0, 36, 4)]}
    assert score(ref, late)["downbeatAccuracy"] == 0.0
    spec = {"sampleRate": 8000, "seed": 3, "leadMs": 500, "tailMs": 1000,
            "patterns": {"a": {"kick": "x...x...x...x...", "hat": "..x...x...x...x."}, "b": {"pad": True}},
            "parts": [{"pattern": "a", "bars": 2, "bpm": 120}, {"pattern": "b", "bars": 2, "bpm": 120}, {"pattern": "a", "bars": 1, "bpm": 120}]}
    samples, sr, exact = render(spec)
    assert sr == 8000 and len(exact["beats"]) == 20 and exact["beats"][0] == 500.0 and exact["beats"][4] == 2500.0
    assert len(exact["onsets"]["low"]) == 12 and exact["onsets"]["high"][0] == 750.0
    assert [4800.0, 8500.0] in exact["quiet"]["low"] and max(abs(v) for v in samples) <= 0.9 + 1e-9, exact["quiet"]
    assert samples == render(spec)[0], "rendering is deterministic"
    for ref in load_references():
        assert ("synthetic" in ref) != ("beats" in ref), ref["id"]
        if "beats" in ref:
            assert ref["beats"] == sorted(ref["beats"]) and ref["media"] and ref["confidence"], ref["id"]
    print("self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--detector", default="default", choices=sorted(PRESETS))
    parser.add_argument("--detector-args", help="extra music_rhythm arguments as JSON")
    parser.add_argument("--songs", help="comma-separated reference ids (default: all)")
    parser.add_argument("--mcp", help="vixen-studio-mcp path")
    parser.add_argument("--media", help="folder with the real songs (default target/show-copy/Media)")
    parser.add_argument("--min-strength", type=float, default=0.0, help="ignore weaker onsets")
    parser.add_argument("--beat-checks", action="store_true", help="also score music_rhythm's per-bar beat checks (B126)")
    parser.add_argument("--json", help="write the scores here")
    parser.add_argument("--compare", help="an earlier --json run to show changes against")
    parser.add_argument("--markdown", action="store_true", help="print markdown tables (default: a JSON summary)")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    try:
        results = run(args)
    except RuntimeError as e:
        sys.exit(f"music_rhythm failed: {e}")
    if args.json:
        Path(args.json).write_text(json.dumps(results, indent=1, sort_keys=True) + "\n")
    compare = json.loads(Path(args.compare).read_text()) if args.compare else None
    if args.markdown or compare:
        print(markdown(results, compare))
    else:
        print(json.dumps(results, indent=1, sort_keys=True))


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Render the animated diagrams in docs/img/:

- crew.gif and crew-dark.gif: one task worked by Mr. Pip and his crew (the README's).
- cycle.gif and cycle-dark.gif: one turn of the agent loop (architecture.md's).

The frames are the diagrams themselves (make_diagrams.crew and turn_cycle), drawn
by headless Chromium, so a GIF can never drift from its SVG. Needs Pillow and
a Chromium: set CHROME, or have Playwright's headless shell or `chromium` installed.

    python3 scripts/make_cycle_gif.py
"""
import glob
import math
import os
import shutil
import subprocess
import tempfile

from PIL import Image

from make_diagrams import (CREW_H, CY, LEAD_PATH, NH, NODES, OUT, RETURN, TOP, W, YOU_PATH,
                           crew, crew_path, turn_cycle, ws_path)

H = 408
MOVE_MS, HOLD_MS, END_MS = 40, 1600, 3200
# (node to light up, caption, hold in ms, edge the token travels to get there)
STEPS = [
    ("you", "1 · You type a message.", HOLD_MS, None),
    ("agent", "2 · The agent stages it with the conversation so far.", HOLD_MS, [(180, CY), (228, CY)]),
    ("model", "3 · One request goes to the model.", HOLD_MS, [(404, CY), (452, CY)]),
    ("tools", "4 · It asks for a tool. The call is checked, approved if it needs to be, and run.", 2400, [(540, TOP + NH), (540, 248)]),
    ("agent", "5 · The results are committed to history.", HOLD_MS, RETURN),
    ("model", "The model is asked again. This time it answers with text only.", 2000, [(404, CY), (452, CY)]),
    ("reply", "The reply is shown and the turn is done.", END_MS, [(628, CY), (700, CY)]),
]
assert all(s[0] in NODES for s in STEPS)


def along(pts, u):
    u = u * u * (3 - 2 * u)  # ease in and out
    seg = [math.dist(a, b) for a, b in zip(pts, pts[1:])]
    t = u * sum(seg)
    for (a, b), n in zip(zip(pts, pts[1:]), seg):
        if t <= n:
            return (a[0] + (b[0] - a[0]) * t / n, a[1] + (b[1] - a[1]) * t / n)
        t -= n
    return pts[-1]


def chrome():
    found = (os.environ.get("CHROME")
             or next(iter(sorted(glob.glob(os.path.expanduser(
                 "~/.cache/ms-playwright/chromium_headless_shell-*/*/chrome-headless-shell")), reverse=True)), None)
             or next(filter(None, map(shutil.which, ["chromium", "chromium-browser", "google-chrome"])), None))
    assert found, "no Chromium found: set CHROME=/path/to/chrome"
    return found


def render(svgs, bg, H=H):
    """Screenshot the SVGs stacked in one page, a few at a time, and cut them apart."""
    out, per = [], 16
    with tempfile.TemporaryDirectory() as tmp:
        for i in range(0, len(svgs), per):
            batch = svgs[i:i + per]
            page, shot = os.path.join(tmp, "p.html"), os.path.join(tmp, "p.png")
            open(page, "w").write(f'<body style="margin:0;background:{bg}">' + "".join(
                f'<div style="height:{H}px">{s}</div>' for s in batch))
            subprocess.run([chrome(), "--no-sandbox", "--hide-scrollbars", f"--screenshot={shot}",
                            f"--window-size={W},{H * len(batch)}", "file://" + page],
                           check=True, capture_output=True)
            im = Image.open(shot).convert("RGB")
            out += [im.crop((0, H * j, W, H * (j + 1))) for j in range(len(batch))]
    return out


def frames_out(svgs, durs, bg, name, H):
    frames = render(svgs, bg, H)
    # One shared palette (taken from a frame that shows the ring and every colour), no dither: flat and small.
    palette = frames[-1].quantize(96, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    frames = [f.quantize(palette=palette, dither=Image.Dither.NONE) for f in frames]
    path = os.path.join(OUT, name)
    frames[0].save(path, save_all=True, append_images=frames[1:], duration=durs, loop=0, optimize=True)
    print(f"{name}: {len(frames)} frames, {sum(durs) / 1000:.1f}s, {os.path.getsize(path) // 1024} KiB")


def join(*paths):
    out = []
    for p in paths:
        out += p[1:] if out and out[-1] == p[0] else p
    return out


D_, A_, O_ = "done", "active", "open"
# (who to ring, caption, hold in ms, path the token travels to get there, goal marks)
CREW_STEPS = [
    (("you",), "You: \u201cThe login test is flaky. Fix it.\u201d", HOLD_MS, None, None),
    (("pip", "goals"), "Mr. Pip works out the goals and keeps them on screen.", 2000, YOU_PATH, [A_, O_, O_, O_]),
    # Read-only crew members run at the same time (#116): a tuple of paths moves together.
    (("socks", "cheshire"), "At the same time: Socks scouts the code, Cheshire gives a second opinion.", 2400,
     (join(crew_path(0), ws_path(0), ws_path(0, up=True)), crew_path(3)), [A_, O_, O_, O_]),
    (("pip",), "Only their reports come back, so Mr. Pip\u2019s context stays small.", 2200,
     (crew_path(0, up=True), crew_path(3, up=True)), [D_, A_, O_, O_]),
    (("mittens", "you"), "Mittens works alone, as the one writer. Each command and edit asks you first.", 2400,
     join(crew_path(1), ws_path(1), ws_path(1, up=True)), [D_, A_, O_, O_]),
    (("garfield",), "Garfield picks holes in the diff. Mittens takes one more pass.", 2200,
     join(crew_path(1, up=True), crew_path(2)), [D_, D_, A_, O_]),
    (("stan",), "Stan checks the goal is really met before Mr. Pip ticks it off.", 2200,
     join(crew_path(2, up=True), crew_path(4)), [D_, D_, D_, A_]),
    (("pip", "you"), "Mr. Pip reports back. You judge the result.", END_MS,
     join(crew_path(4, up=True), [(440, 176), (440, 148)], LEAD_PATH), [D_, D_, D_, D_]),
]
CREW_SUB = "One task, start to finish."


def build_crew(theme, name, bg):
    svgs, durs, shown, marks = [], [], None, None
    for active, caption, hold, path, goals in CREW_STEPS:
        if path:
            paths = path if isinstance(path, tuple) else (path,)
            n = max(10, max(round(sum(math.dist(a, b) for a, b in zip(p, p[1:])) / 14) for p in paths))
            for t in range(n):
                svgs.append(crew((), [along(p, t / (n - 1)) for p in paths], shown, marks, CREW_SUB).svg(theme))
                durs.append(MOVE_MS)
        shown, marks = caption, goals
        svgs.append(crew(active, None, caption, goals, CREW_SUB).svg(theme))
        durs.append(hold)
    frames_out(svgs, durs, bg, name, CREW_H)


def build(theme, name, bg):
    svgs, durs = [], []
    for node, caption, hold, path in STEPS:
        if path:
            n = max(8, round(sum(math.dist(a, b) for a, b in zip(path, path[1:])) / 12))
            for t in range(n):
                svgs.append(turn_cycle(None, along(path, t / (n - 1)), shown, "From your message to the reply.").svg(theme))
                durs.append(MOVE_MS)
        shown = caption
        svgs.append(turn_cycle(node, None, caption, "From your message to the reply.").svg(theme))
        durs.append(hold)
    frames_out(svgs, durs, bg, name, H)


if __name__ == "__main__":
    build_crew("light", "crew.gif", "#ffffff")
    build_crew("dark", "crew-dark.gif", "#0d1117")
    build("light", "cycle.gif", "#ffffff")
    build("dark", "cycle-dark.gif", "#0d1117")

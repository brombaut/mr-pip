#!/usr/bin/env python3
"""Render docs/img/cycle.gif: the Mr. Pip turn cycle. Needs Pillow and DejaVu fonts.

    python3 scripts/make_cycle_gif.py
"""
from PIL import Image, ImageDraw, ImageFont

W, H, K = 900, 330, 2  # K: supersampling factor for smooth edges
F = "/usr/share/fonts/truetype/dejavu/DejaVuSans%s.ttf"
font = lambda s, b=False: ImageFont.truetype(F % ("-Bold" if b else ""), s * K)
BG, BOX, LINE, TXT, MUTED = "#ffffff", "#f6f8fa", "#afb8c1", "#1f2328", "#656d76"
ACC, ACCBG, OK, OKBG, ASK, ASKBG = "#d9730d", "#fff1e5", "#1a7f37", "#e6f6ea", "#9a6700", "#fff8c5"

# name, subtitle, centre x, centre y, idle fill, idle outline
S = [
    ("You", "type a message", 90, 90, BOX, LINE),
    ("Agent", "history + message", 270, 90, BOX, LINE),
    ("Model", "one request, one reply", 470, 90, BOX, LINE),
    ("Approval", "exact action shown", 670, 90, ASKBG, ASK),
    ("Tool", "runs in the workspace", 810, 200, BOX, LINE),
    ("Reply", "shown to you", 470, 230, OKBG, OK),
]
BW, BH = 150, 62
# (from, to, caption)  -- to == from means "stay"
STEPS = [
    (0, 0, "1. You type a message."),
    (0, 1, "2. The agent stages it with the conversation history."),
    (1, 2, "3. One request goes to the model."),
    (2, 3, "4. The model asks to run a command. Mr. Pip shows it and waits."),
    (3, 4, "5. You say yes (or --purr and its guard do). The tool runs."),
    (4, 2, "6. The result goes back to the model, and it is asked again."),
    (2, 5, "7. This time it just answers."),
    (5, 5, "8. The reply is shown. Every step was logged. Esc cancels any time."),
]
ARROWS = [(0, 1), (1, 2), (2, 3), (3, 4), (4, 2), (2, 5)]


def edge(a, b):
    (_, _, ax, ay, *_), (_, _, bx, by, *_) = S[a], S[b]
    dx, dy = bx - ax, by - ay
    k = 1 / max(abs(dx) / (BW / 2 + 1), abs(dy) / (BH / 2 + 1))
    return (ax + dx * k, ay + dy * k), (bx - dx * k, by - dy * k)


def frame(active, pos, caption):
    im = Image.new("RGB", (W * K, H * K), BG)
    d = ImageDraw.Draw(im)
    sc = lambda *v: [x * K for x in v]
    for a, b in ARROWS:
        (x1, y1), (x2, y2) = edge(a, b)
        d.line(sc(x1, y1, x2, y2), fill=LINE, width=2 * K)
    for i, (name, sub, cx, cy, fill, out) in enumerate(S):
        on = i == active
        d.rounded_rectangle(sc(cx - BW / 2, cy - BH / 2, cx + BW / 2, cy + BH / 2), 10 * K,
                            fill=ACCBG if on else fill, outline=ACC if on else out, width=(3 if on else 2) * K)
        d.text((cx * K, (cy - 9) * K), name, font=font(15, True), fill=TXT, anchor="mm")
        d.text((cx * K, (cy + 14) * K), sub, font=font(11), fill=MUTED, anchor="mm")
    x, y = pos
    d.ellipse(sc(x - 9, y - 9, x + 9, y + 9), fill=ACC, outline=BG, width=2 * K)
    d.rounded_rectangle(sc(20, 280, W - 20, 318), 10 * K, fill=BOX, outline=LINE, width=2 * K)
    d.text((W / 2 * K, 299 * K), caption, font=font(14), fill=TXT, anchor="mm")
    d.text((W / 2 * K, 24 * K), "One turn of Mr. Pip", font=font(17, True), fill=TXT, anchor="mm")
    return im.resize((W, H), Image.LANCZOS)


frames, durs = [], []
for a, b, cap in STEPS:
    ca, cb = S[a][2:4], S[b][2:4]
    if a == b:
        frames.append(frame(a, ca, cap)); durs.append(1500)
        continue
    for t in range(9):  # dot travels a -> b, box b lights up on arrival
        u = t / 8
        frames.append(frame(b if u == 1 else a, (ca[0] + (cb[0] - ca[0]) * u, ca[1] + (cb[1] - ca[1]) * u), cap))
        durs.append(1200 if u == 1 else 70)
frames[0].save("docs/img/cycle.gif", save_all=True, append_images=frames[1:], duration=durs, loop=0,
               optimize=True)
print(len(frames), "frames")

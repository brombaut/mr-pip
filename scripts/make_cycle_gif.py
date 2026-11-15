#!/usr/bin/env python3
"""Render docs/img/cycle.gif: the Mr. Pip turn cycle (same layout as agent-loop.svg).
Needs Pillow and the DejaVu fonts.

    python3 scripts/make_cycle_gif.py
"""
import math
from PIL import Image, ImageDraw, ImageFilter, ImageFont

W, H, K = 990, 440, 2  # K: supersampling for smooth edges
F = "/usr/share/fonts/truetype/dejavu/DejaVuSans%s.ttf"
font = lambda s, b=False: ImageFont.truetype(F % ("-Bold" if b else ""), round(s * K))
BG, PANEL, BD, LINE, TXT, MUTED = "#ffffff", "#f6f8fa", "#d0d7de", "#7d8590", "#1f2328", "#59636e"
C = {  # kind: (fill, stroke)
    "n": ("#ffffff", BD), "blue": ("#ddf4ff", "#0969da"), "orange": ("#fff1e5", "#d9730d"),
    "amber": ("#fff8c5", "#9a6700"), "green": ("#dafbe1", "#1a7f37"),
}
ACC = "#d9730d"
Y = 112
# key: (kind, x, y, w, h, title, sub, badge)
N = {
    "you": ("n", 28, Y, 150, 76, "You", "type a message", "1"),
    "agent": ("blue", 216, Y, 180, 76, "Agent", "adds it to history", "2"),
    "model": ("orange", 434, Y, 180, 76, "Model", "request and reply", "3"),
    "reply": ("green", 818, Y, 144, 76, "Reply", "shown to you", "✓"),
    "tool": ("n", 606, 282, 200, 76, "Tool round", "validate, ask, run", "4"),
}
DIA = (706, Y + 38, 66, 52)  # cx, cy, half-w, half-h
cen = lambda k: (N[k][1] + N[k][3] / 2, N[k][2] + N[k][4] / 2)
P = {k: cen(k) for k in N}
P["dia"] = DIA[:2]
LOOP = [(606, 320), (306, 320), (306, Y + 76)]  # tool round -> agent (visible edge)
EDGES = [[(178, 150), (216, 150)], [(396, 150), (434, 150)], [(614, 150), (640, 150)],
         [(772, 150), (818, 150)], [(706, 202), (706, 282)], LOOP]
STEPS = [  # (waypoints, caption)
    ([P["you"]], "1. You type a message."),
    ([P["you"], P["agent"]], "2. The agent adds it to the conversation history."),
    ([P["agent"], P["model"]], "3. One request goes to the model."),
    ([P["model"], P["dia"]], "4. The model asks to run a command."),
    ([P["dia"], (706, 320), P["tool"]], "4. Mr. Pip shows it and waits for your yes. Then the tool runs."),
    ([P["tool"], (606, 320), (306, 320), P["agent"]], "5. The result is committed and the model is asked again."),
    ([P["agent"], P["model"], P["dia"], P["reply"]], "This time the model just answers."),
    ([P["reply"]], "The reply is shown. Every step was logged, and Esc cancels any time."),
]
ACTIVE = lambda i: ["you", "agent", "model", "dia", "tool", "agent", "reply", "reply"][i]


def sc(*v):
    return [x * K for x in v]


def arrow(d, pts, col, wd):
    d.line(sc(*[c for p in pts for c in p]), fill=col, width=round(wd * K), joint="curve")
    (x0, y0), (x1, y1) = pts[-2], pts[-1]
    a = math.atan2(y1 - y0, x1 - x0)
    tip = (x1, y1)
    l = [(x1 - 9 * math.cos(a - 0.45), y1 - 9 * math.sin(a - 0.45)), (x1 - 9 * math.cos(a + 0.45), y1 - 9 * math.sin(a + 0.45))]
    d.line(sc(*l[0], *tip, *l[1]), fill=col, width=round(wd * K), joint="curve")


def box(d, k, on):
    kind, x, y, w, h, title, sub, badge = N[k]
    fill, out = C[kind]
    d.rounded_rectangle(sc(x, y, x + w, y + h), 12 * K, fill=C["orange"][0] if on else fill,
                        outline=ACC if on else out, width=round((3 if on else 1.5) * K))
    cy = y + h / 2
    bc = ACC if on else (out if kind != "n" else LINE)
    d.ellipse(sc(x + 12, cy - 12, x + 36, cy + 12), fill=bc)
    d.text(((x + 24) * K, cy * K), badge, font=font(12, True), fill="#fff", anchor="mm")
    d.text(((x + 46) * K, (cy - 8) * K), title, font=font(14, True), fill=TXT, anchor="lm")
    d.text(((x + 46) * K, (cy + 11) * K), sub, font=font(12), fill=MUTED, anchor="lm")


def diamond(d, on):
    cx, cy, hw, hh = DIA
    d.polygon(sc(cx, cy - hh, cx + hw, cy, cx, cy + hh, cx - hw, cy), fill="#fff1e5" if on else C["amber"][0])
    d.line(sc(cx, cy - hh, cx + hw, cy, cx, cy + hh, cx - hw, cy, cx, cy - hh), fill=ACC if on else C["amber"][1],
           width=round((3 if on else 1.5) * K), joint="curve")
    d.text((cx * K, (cy - 6) * K), "Tool calls", font=font(14, True), fill=TXT, anchor="mm")
    d.text((cx * K, (cy + 12) * K), "in the reply?", font=font(12), fill=MUTED, anchor="mm")


def base():
    im = Image.new("RGB", (W * K, H * K), BG)
    sh = Image.new("L", im.size, 0)
    sd = ImageDraw.Draw(sh)
    for kind, x, y, w, h, *_ in N.values():
        sd.rounded_rectangle(sc(x, y + 3, x + w, y + h + 3), 12 * K, fill=60)
    im.paste("#1f2328", mask=sh.filter(ImageFilter.GaussianBlur(5 * K)))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle(sc(1, 1, W - 1, H - 1), 16 * K, outline=BD, width=K)
    d.text((32 * K, 44 * K), "One turn of Mr. Pip", font=font(19, True), fill=TXT, anchor="ls")
    d.text((32 * K, 64 * K), "From your message to the reply.", font=font(13), fill=MUTED, anchor="ls")
    for e in EDGES:
        arrow(d, e, LINE, 1.75)
    return im


def frame(bg, active, pos, caption):
    im = bg.copy()
    d = ImageDraw.Draw(im)
    for k in N:
        box(d, k, active == k)
    diamond(d, active == "dia")
    d.rounded_rectangle(sc(28, 384, W - 28, 420), 18 * K, fill=PANEL, outline=BD, width=K)
    d.text((W / 2 * K, 402 * K), caption, font=font(14), fill=TXT, anchor="mm")
    x, y = pos
    d.ellipse(sc(x - 9, y - 9, x + 9, y + 9), fill=ACC, outline="#fff", width=2 * K)
    return im.resize((W, H), Image.LANCZOS)


def along(pts, u):
    seg = [math.dist(a, b) for a, b in zip(pts, pts[1:])]
    t = u * sum(seg)
    for (a, b), L in zip(zip(pts, pts[1:]), seg):
        if t <= L:
            return (a[0] + (b[0] - a[0]) * t / L, a[1] + (b[1] - a[1]) * t / L)
        t -= L
    return pts[-1]


bg = base()
frames, durs = [], []
for i, (pts, cap) in enumerate(STEPS):
    act = ACTIVE(i)
    if len(pts) == 1:
        frames.append(frame(bg, act, pts[0], cap)); durs.append(1800)
        continue
    n = 6 * (len(pts) - 1)
    for t in range(n + 1):
        u = t / n
        frames.append(frame(bg, act if u == 1 else None, along(pts, u), cap))
        durs.append(1400 if u == 1 else 60)
frames[0].save("docs/img/cycle.gif", save_all=True, append_images=frames[1:], duration=durs, loop=0, optimize=True)
print(len(frames), "frames")

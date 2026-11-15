#!/usr/bin/env python3
"""Generate the SVG diagrams in docs/img/ (theme-aware: follows light/dark).

    python3 scripts/make_diagrams.py
"""
import os

OUT = os.path.join(os.path.dirname(__file__), "..", "docs", "img")

CSS = """
:root{--bg:#fff;--panel:#f6f8fa;--bd:#d0d7de;--line:#7d8590;--text:#1f2328;--muted:#59636e;--on:#fff;
--blue:#0969da;--blue-t:#ddf4ff;--orange:#d9730d;--orange-t:#fff1e5;--amber:#9a6700;--amber-t:#fff8c5;
--green:#1a7f37;--green-t:#dafbe1;--red:#cf222e;--red-t:#ffebe9;--shadow:#1f2328}
@media (prefers-color-scheme:dark){:root{--bg:#0d1117;--panel:#151b23;--bd:#30363d;--line:#7d8590;--text:#e6edf3;--muted:#9198a1;--on:#0d1117;
--blue:#4493f8;--blue-t:#10243f;--orange:#f0883e;--orange-t:#3a2410;--amber:#d29922;--amber-t:#352b0b;
--green:#3fb950;--green-t:#0f2e1a;--red:#f85149;--red-t:#3d1316;--shadow:#000}}
text{font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Helvetica,Arial,sans-serif;fill:var(--text);font-size:14px}
.ti{font-size:19px;font-weight:700}.su{font-size:13px;fill:var(--muted)}
.t{font-weight:650}.s{font-size:12px;fill:var(--muted)}.cap{font-size:11px;font-weight:700;letter-spacing:.09em;fill:var(--muted)}
.m{text-anchor:middle}.bn{font-size:12px;font-weight:700;fill:var(--on);text-anchor:middle}
.card{fill:var(--bg);stroke:var(--bd)}
.panel{fill:var(--panel);stroke:var(--bd)}
.n{fill:var(--bg);stroke:var(--bd);stroke-width:1.5;filter:url(#sh)}
.blue{fill:var(--blue-t);stroke:var(--blue);stroke-width:1.5;filter:url(#sh)}
.orange{fill:var(--orange-t);stroke:var(--orange);stroke-width:1.75;filter:url(#sh)}
.amber{fill:var(--amber-t);stroke:var(--amber);stroke-width:1.5;filter:url(#sh)}
.green{fill:var(--green-t);stroke:var(--green);stroke-width:1.5;filter:url(#sh)}
.red{fill:var(--red-t);stroke:var(--red);stroke-width:1.5;filter:url(#sh)}
.f-blue{fill:var(--blue)}.f-orange{fill:var(--orange)}.f-amber{fill:var(--amber)}.f-green{fill:var(--green)}.f-red{fill:var(--red)}.f-n{fill:var(--line)}
.e{fill:none;stroke:var(--line);stroke-width:1.75;stroke-linecap:round;stroke-linejoin:round}
.eo{fill:none;stroke:var(--orange);stroke-width:2.5;stroke-linecap:round;stroke-linejoin:round}
.dash{stroke-dasharray:6 5}
.pill{fill:var(--bg);stroke:var(--bd)}
.ah{fill:var(--line)}.aho{fill:var(--orange)}
"""

DEFS = """<defs>
<filter id="sh" x="-10%" y="-12%" width="120%" height="135%"><feDropShadow dx="0" dy="2" stdDeviation="2.5" flood-color="var(--shadow)" flood-opacity=".13"/></filter>
<marker id="a" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M1,1L9,5L1,9" fill="none" stroke="var(--line)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></marker>
<marker id="o" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M1,1L9,5L1,9" fill="none" stroke="var(--orange)" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></marker>
</defs>"""


class D:
    def __init__(s, w, h, title, sub, label):
        s.w, s.h, s.label, s.parts = w, h, label, []
        s.parts.append(f'<rect x=".75" y=".75" width="{w-1.5}" height="{h-1.5}" rx="16" class="card"/>')
        s.parts.append(f'<text x="32" y="44" class="ti">{title}</text><text x="32" y="64" class="su">{sub}</text>')

    def fits(s, text, w, size, bold, pad):
        est = len(text) * size * (0.60 if bold else 0.55)
        assert est <= w - pad, f"text too wide for box ({est:.0f} > {w-pad}): {text!r}"

    def node(s, x, y, w, h, kind, title, sub=None, badge=None):
        r = 12
        s.parts.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" class="{kind}"/>')
        cy = y + h / 2
        if badge is not None:
            s.parts.append(f'<circle cx="{x+24}" cy="{cy}" r="12" class="f-{kind}"/><text x="{x+24}" y="{cy+4.2}" class="bn">{badge}</text>')
            tx, anchor, pad = x + 46, "", 58
        else:
            tx, anchor, pad = x + w / 2, " m", 20
        s.fits(title, w, 14, True, pad)
        if sub:
            s.fits(sub, w, 12, False, pad)
            s.parts.append(f'<text x="{tx}" y="{cy-3}" class="t{anchor}">{title}</text><text x="{tx}" y="{cy+15}" class="s{anchor}">{sub}</text>')
        else:
            s.parts.append(f'<text x="{tx}" y="{cy+5}" class="t{anchor}">{title}</text>')

    def diamond(s, cx, cy, hw, hh, kind, l1, l2=None):
        s.parts.append(f'<path d="M{cx} {cy-hh} L{cx+hw} {cy} L{cx} {cy+hh} L{cx-hw} {cy} Z" class="{kind}" stroke-linejoin="round"/>')
        if l2:
            s.parts.append(f'<text x="{cx}" y="{cy-2}" class="t m">{l1}</text><text x="{cx}" y="{cy+15}" class="s m">{l2}</text>')
        else:
            s.parts.append(f'<text x="{cx}" y="{cy+5}" class="t m">{l1}</text>')

    def panel(s, x, y, w, h, cap, desc):
        s.parts.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="14" class="panel"/>')
        s.parts.append(f'<text x="{x+20}" y="{y+26}" class="cap">{cap}</text><text x="{x+20}" y="{y+45}" class="s">{desc}</text>')

    def edge(s, pts, orange=False, dash=False, start=False, r=10):
        d = f"M{pts[0][0]} {pts[0][1]}"
        for i in range(1, len(pts) - 1):
            (x0, y0), (x1, y1), (x2, y2) = pts[i - 1], pts[i], pts[i + 1]
            def toward(ax, ay, bx, by):
                dx, dy = bx - ax, by - ay
                n = max((dx * dx + dy * dy) ** 0.5, 1e-9)
                k = min(r, n / 2) / n
                return ax + dx * k, ay + dy * k
            p1 = toward(x1, y1, x0, y0)
            p2 = toward(x1, y1, x2, y2)
            d += f" L{p1[0]:.1f} {p1[1]:.1f} Q{x1} {y1} {p2[0]:.1f} {p2[1]:.1f}"
        d += f" L{pts[-1][0]} {pts[-1][1]}"
        cls = ("eo" if orange else "e") + (" dash" if dash else "")
        ms = f' marker-start="url(#{"o" if orange else "a"})"' if start else ""
        s.parts.append(f'<path d="{d}" class="{cls}" marker-end="url(#{"o" if orange else "a"})"{ms}/>')

    def pill(s, cx, cy, text):
        w = len(text) * 6.3 + 18
        s.parts.append(f'<rect x="{cx-w/2:.1f}" y="{cy-10}" width="{w:.1f}" height="20" rx="10" class="pill"/><text x="{cx}" y="{cy+4}" class="s m">{text}</text>')

    def text(s, x, y, t, cls="s", center=False):
        s.parts.append(f'<text x="{x}" y="{y}" class="{cls}{" m" if center else ""}">{t}</text>')

    def save(s, name):
        svg = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {s.w} {s.h}" width="{s.w}" height="{s.h}" role="img" aria-label="{s.label}">\n'
               f'<title>{s.label}</title>\n<style>{CSS}</style>\n{DEFS}\n' + "\n".join(s.parts) + "\n</svg>\n")
        open(os.path.join(OUT, name), "w").write(svg)


# ---------------------------------------------------------------- 1. turn cycle
d = D(980, 420, "One turn of Mr. Pip", "From your message to the reply. The numbers match the steps in architecture.md.",
      "The Mr. Pip turn cycle: you type, the agent asks the model, tool calls loop through approval and tools until the model replies")
Y = 120
d.node(32, Y, 170, 76, "n", "You", "type a message", 1)
d.node(250, Y, 190, 76, "blue", "Agent", "adds it to history", 2)
d.node(488, Y, 190, 76, "orange", "Model", "one request, one reply", 3)
d.diamond(790, Y + 38, 70, 52, "amber", "Tool calls", "in the reply?")
d.node(900 - 8 + 0, Y, 0, 0, "n", "") if False else None
d.node(32 + 0, 0, 0, 0, "n", "") if False else None
d.edge([(202, Y + 38), (250, Y + 38)])
d.edge([(440, Y + 38), (488, Y + 38)])
d.edge([(678, Y + 38), (720, Y + 38)])
# reply: below-right of the diamond, via "no"
d.node(742, 290, 200, 64, "green", "Reply", "shown to you", "✓")
d.edge([(860, Y + 38), (940, Y + 38), (940, 322), (942, 322)]) if False else None
d.edge([(790, Y + 90), (790, 290)])
d.pill(790, 240, "no")
# tool round
d.node(488, 290, 220, 64, "n", "Tool round", "validate, ask, run", 4)
d.edge([(860, Y + 38), (920, Y + 38), (920, 322), (942, 322)]) if False else None
d.edge([(860, Y + 38), (932, Y + 38), (932, 258), (640, 258), (640, 290)]) if False else None
d.edge([(790, Y + 90), (790, 290)]) if False else None
d.save("agent-loop.svg") if False else None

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
        assert est <= w - pad + 2, f"text too wide for box ({est:.0f} > {w-pad}): {text!r}"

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

    def edge(s, pts, orange=False, dash=False, start=False, r=10, arrow=True):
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
        me = f' marker-end="url(#{"o" if orange else "a"})"' if arrow else ""
        s.parts.append(f'<path d="{d}" class="{cls}"{me}{ms}/>')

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
d = D(990, 440, "One turn of Mr. Pip", "From your message to the reply. The numbers match the steps in architecture.md.",
      "The Mr. Pip turn cycle: you type, the agent asks the model, tool calls loop through approval and tools until the model replies")
Y = 112
d.node(28, Y, 150, 76, "n", "You", "type a message", 1)
d.node(216, Y, 180, 76, "blue", "Agent", "adds it to history", 2)
d.node(434, Y, 180, 76, "orange", "Model", "request and reply", 3)
d.diamond(706, Y + 38, 66, 52, "amber", "Tool calls", "in the reply?")
d.node(818, Y, 144, 76, "green", "Reply", "shown to you", "\u2713")
d.edge([(178, Y + 38), (216, Y + 38)])
d.edge([(396, Y + 38), (434, Y + 38)], orange=True)
d.edge([(614, Y + 38), (640, Y + 38)], orange=True)
d.edge([(772, Y + 38), (818, Y + 38)])
d.pill(795, Y + 38, "no")
d.node(606, 282, 200, 76, "n", "Tool round", "validate, ask, run", 4)
d.edge([(706, Y + 90), (706, 282)])
d.pill(706, 240, "yes")
d.edge([(606, 320), (306, 320), (306, Y + 76)], orange=True)
d.pill(456, 320, "5 \u00b7 results committed, ask again")
d.parts.append('<rect x="28" y="384" width="934" height="36" rx="18" class="panel"/>')
for x, c, t in [(60, "f-blue", "Every step is appended to the session log"), (402, "f-amber", "Esc cancels at any point"), (640, "f-green", "No server, no hidden state")]:
    d.parts.append(f'<circle cx="{x}" cy="402" r="4.5" class="{c}"/>')
    d.text(x + 14, 406, t)
d.save("agent-loop.svg")

# ---------------------------------------------------------------- 2. layers
d = D(900, 700, "The parts of Mr. Pip", "Three layers, each knowing only about the one below it.",
      "Layered architecture: terminal frontend, chat rules, agent, then the model client and tool registry")
d.panel(32, 88, 836, 124, "TERMINAL FRONTEND", "owns the screen, the typed line, the answer to each approval, the cancel decision")
for i, (t, sub) in enumerate([("Input thread", "keys or lines"), ("Chat loop", "draws, prompts, cancels"), ("Display rules", "sanitize, redact"), ("Command guard", "denylist for --purr")]):
    d.node(52 + i * 202, 146, 186, 48, "n", t, sub)
d.panel(32, 244, 836, 66, "CHAT RULES", "turn start and finish, slash commands, approval channel, usage counters, what gets logged")
d.node(32, 360, 420, 70, "orange", "Agent", "history, system prompt, inference and tool loop")
d.node(480, 360, 388, 70, "n", "Session log", "append-only JSON lines in ~/.mrpip/sessions")
d.node(32, 476, 200, 64, "n", "Model client", "Responses or Anthropic")
d.node(272, 476, 200, 64, "n", "Tool registry", "validate and dispatch")
d.node(512, 476, 170, 64, "green", "Read-only tools", "read, list, search")
d.node(698, 476, 170, 64, "amber", "Tools that ask", "bash, edit, fetch")
d.node(32, 580, 200, 52, "n", "Inference service")
d.node(512, 580, 356, 52, "n", "Workspace (pinned directory)")
d.edge([(450, 212), (450, 244)])
d.edge([(242, 310), (242, 360)])
d.edge([(674, 310), (674, 360)])
d.edge([(132, 430), (132, 476)])
d.edge([(372, 430), (372, 476)])
d.edge([(472, 508), (512, 508)])
d.edge([(492, 508), (492, 456), (783, 456), (783, 476)])
d.edge([(132, 540), (132, 580)])
d.edge([(597, 540), (597, 580)])
d.edge([(783, 540), (783, 580)])
d.text(450, 668, "Approval requests travel back up from the tools that ask, through the chat rules, to the terminal.", "s", True)
d.save("layers.svg")

# ---------------------------------------------------------------- 3. approvals
d = D(960, 632, "What happens when the model calls a tool", "Read-only tools run; everything else shows the exact action and waits for an answer.",
      "Tool-call approval flow: read-only tools run, others show the action and wait for you, --purr or --dangerously-purr")
d.node(330, 90, 280, 52, "orange", "Tool call from the model")
d.edge([(470, 142), (470, 166)])
d.diamond(470, 210, 120, 44, "amber", "Read-only tool?", "read, list, search")
d.node(40, 182, 250, 56, "green", "Runs without asking", "confined to the workspace")
d.edge([(350, 210), (290, 210)])
d.pill(320, 210, "yes")
d.edge([(470, 254), (470, 300)])
d.pill(470, 277, "no: bash, edit_file, web_fetch")
d.node(330, 300, 280, 56, "amber", "Show the exact action", "the command, the diff or the URL")
d.edge([(470, 356), (470, 386)])
d.diamond(470, 430, 130, 44, "blue", "Who answers?", "set by flags at startup")
d.node(40, 402, 230, 56, "blue", "Default: you", "only y or yes approves")
d.edge([(340, 430), (270, 430)])
d.node(650, 376, 270, 80, "n", "--purr", "edits and fetches: auto")
d.text(785, 446, "bash: guard agrees = auto, else asks", "s", True)
d.node(650, 466, 270, 52, "red", "--dangerously-purr", "everything auto, nothing checked")
d.edge([(600, 430), (650, 430)])
d.edge([(626, 430), (626, 492), (650, 492)])
d.node(330, 516, 280, 56, "green", "Approved", "logged with who answered, then runs")
d.node(40, 516, 230, 56, "red", "Not approved", "model is told, nothing runs")
d.edge([(155, 458), (155, 516)])
d.pill(155, 487, "n, Esc, no input")
d.edge([(230, 458), (230, 486), (370, 486), (370, 516)])
d.pill(300, 486, "y")
d.edge([(920, 416), (940, 416), (940, 544), (610, 544)])
d.edge([(920, 492), (940, 492)], arrow=False)
d.pill(775, 544, "auto-approved, still shown and logged")
d.text(480, 606, "Anything unclear fails closed: no handler, closed channel, cancelled turn or vanished terminal all mean \u201cnot approved\u201d.", "s", True)
d.save("approvals.svg")

# ---------------------------------------------------------------- 4. system prompt
d = D(900, 670, "How the system prompt is assembled", "Once, at startup. It is stored beside history, not in it.",
      "System prompt assembly: base prompt, tool rules, environment and project instructions, stored beside history")
cards = [("n", "prompts/system.md", "identity, communication, terminal writing style", "always"),
         ("amber", "prompts/system-tools.md", "tool rules, approvals, testing, destructive commands", "only with tools on"),
         ("green", "# Environment", "workspace, OS, date, approval level, CLI tools, git snapshot", "tools on adds approvals, CLI tools, git"),
         ("blue", "# Project instructions", "AGENTS.md / CLAUDE.md up to the git root, plus ~/.mrpip", "tools on, 32 KiB cap")]
for i, (k, t, sub, tag) in enumerate(cards):
    y = 96 + i * 76
    d.node(32, y, 520, 62, k, t, sub, i + 1)
    d.text(572, y + 35, tag)
d.node(32, 430, 300, 64, "orange", "System prompt", "sent as instructions / system")
d.node(368, 430, 300, 64, "n", "History", "messages, replies, tool results")
d.edge([(182, 386), (182, 430)])
d.node(200, 550, 300, 64, "orange", "Every request", "carries both, plus the tool list")
d.edge([(182, 494), (182, 522), (280, 522), (280, 550)])
d.edge([(518, 494), (518, 522), (420, 522), (420, 550)])
d.text(450, 646, "So /compact, /new and /resume keep it, and session logs never store it.", "s", True)
d.save("prompt.svg")

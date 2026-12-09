#!/usr/bin/env python3
"""Generate the SVG diagrams in docs/img/ (theme-aware: they follow light/dark).

    python3 scripts/make_diagrams.py

One visual system for every diagram (and for cycle.gif, which renders
`turn_cycle` from here):
  - 880px canvas, 32px margins, 8px grid, node radius 10, panel radius 14.
  - Type: 18 title, 13 subtitle, 14 node title, 12 secondary, 11 caps.
  - Colour is a role, never decoration, and always comes with a label or icon:
    blue = you, purple = the model, green = runs / committed,
    amber = waits for an answer, red = does not run. Mr. Pip's own parts are neutral.
  - Solid arrows are calls; dashed arrows are the approval path.
"""
import os

OUT = os.path.join(os.path.dirname(__file__), "..", "docs", "img")
W = 880

LIGHT = ("--bg:#ffffff;--panel:#f6f8fa;--bd:#d1d9e0;--line:#818b98;--ink:#1f2328;--muted:#59636e;"
         "--blue:#0969da;--blue-t:#ddf4ff;--purple:#8250df;--purple-t:#fbefff;--green:#1a7f37;--green-t:#dafbe1;"
         "--amber:#9a6700;--amber-t:#fff8c5;--red:#cf222e;--red-t:#ffebe9")
DARK = ("--bg:#0d1117;--panel:#151b23;--bd:#3d444d;--line:#7d8590;--ink:#f0f6fc;--muted:#9198a1;"
        "--blue:#4493f8;--blue-t:#0f2a4d;--purple:#ab7df8;--purple-t:#2a1d4a;--green:#3fb950;--green-t:#0f2e1a;"
        "--amber:#d29922;--amber-t:#3a2d0a;--red:#f85149;--red-t:#3d1316")
ROLES = ("n", "blue", "purple", "green", "amber", "red")
SANS = '-apple-system,BlinkMacSystemFont,"Segoe UI","Noto Sans",Helvetica,Arial,sans-serif'
MONO = 'ui-monospace,SFMono-Regular,"SF Mono",Menlo,Consolas,"Liberation Mono",monospace'


def css(theme=None):
    """theme None follows the viewer; "light"/"dark" pin it (used for the GIF)."""
    if theme == "dark":
        root = f":root{{{DARK}}}"
    elif theme == "light":
        root = f":root{{{LIGHT}}}"
    else:
        root = f":root{{{LIGHT}}}@media (prefers-color-scheme:dark){{:root{{{DARK}}}}}"
    out = root + f"""
text{{font-family:{SANS};font-size:14px;fill:var(--ink)}}
.ti{{font-size:18px;font-weight:700}}.su{{font-size:13px;fill:var(--muted)}}
.t{{font-weight:600}}.s{{font-size:12px;fill:var(--muted)}}.si{{font-size:12px}}
.cap{{font-size:11px;font-weight:700;letter-spacing:.08em;fill:var(--muted)}}
.mono{{font-family:{MONO};font-size:13px}}.m{{text-anchor:middle}}.e{{text-anchor:end}}
.bn{{font-size:11px;font-weight:700;fill:var(--bg);text-anchor:middle}}
.card{{fill:var(--bg);stroke:var(--bd)}}.panel{{fill:var(--panel);stroke:var(--bd)}}
.hair{{stroke:var(--bd);fill:none}}.lbl{{fill:var(--bg)}}.lblp{{fill:var(--panel)}}
.ic{{fill:none;stroke-width:1.5;stroke-linecap:round;stroke-linejoin:round}}
.ed{{fill:none;stroke-width:1.5;stroke-linecap:round;stroke-linejoin:round}}
.strong{{stroke-width:2.25}}.dash{{stroke-dasharray:5 5}}
.staged{{fill:var(--bg);stroke:var(--line);stroke-dasharray:4 3}}
.ring{{fill:none;stroke:var(--ink);stroke-width:2.5}}
.tok{{fill:var(--ink);stroke:var(--bg);stroke-width:3}}
"""
    for r in ROLES:
        c = "var(--line)" if r == "n" else f"var(--{r})"
        tint = "var(--bg)" if r == "n" else f"var(--{r}-t)"
        out += (f".s-{r}{{stroke:{c}}}.f-{r}{{fill:{c}}}.c-{r}{{fill:{'var(--muted)' if r == 'n' else c}}}"
                f".n-{r}{{fill:{tint};stroke:{'var(--bd)' if r == 'n' else c};stroke-width:1.25}}\n")
    return out + ".s-ink{stroke:var(--ink)}.f-ink{fill:var(--ink)}\n"


# 16x16 line icons, drawn in the node's role colour.
ICONS = {
    "user": '<circle cx="8" cy="5.25" r="2.75"/><path d="M2.5 14c.6-3 2.8-4.5 5.5-4.5s4.9 1.5 5.5 4.5"/>',
    "loop": '<path d="M13.5 8a5.5 5.5 0 0 1-9.9 3.3M2.5 8a5.5 5.5 0 0 1 9.9-3.3"/><path d="M12.6 1.6v3.1H9.5M3.4 14.4v-3.1h3.1"/>',
    "model": '<path d="M8 1.5l1.7 4.8 4.8 1.7-4.8 1.7L8 14.5l-1.7-4.8L1.5 8l4.8-1.7z"/>',
    "bolt": '<path d="M9 1.5L3.5 9H8l-1 5.5L12.5 7H8z"/>',
    "check": '<path d="M3 8.5l3.2 3.2L13 4.8"/>',
    "x": '<path d="M4 4l8 8M12 4l-8 8"/>',
    "file": '<path d="M4 1.5h5l3.5 3.5v9.5H4zM9 1.5V5h3.5M6.25 8.5h4M6.25 11h4"/>',
    "folder": '<path d="M1.5 4v9h13V5.5H8L6.5 3.5h-5z"/>',
    "cloud": '<path d="M4.6 12.5a3 3 0 0 1-.5-5.95 4 4 0 0 1 7.7-.55 3.25 3.25 0 0 1-.3 6.5z"/>',
    "shield": '<path d="M8 1.5l5.5 2v4.2c0 3.2-2.2 5.6-5.5 6.8-3.3-1.2-5.5-3.6-5.5-6.8V3.5z"/>',
    "eye": '<path d="M1.5 8S3.9 3.5 8 3.5 14.5 8 14.5 8 12.1 12.5 8 12.5 1.5 8 1.5 8z"/><circle cx="8" cy="8" r="2"/>',
    "chat": '<path d="M2.5 3h11v8H8l-3 2.5V11H2.5z"/>',
    "term": '<rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M4.5 6l2.5 2-2.5 2M8.5 10.5h3"/>',
    "flag": '<path d="M4 14.5v-12M4 3h8.5l-2 3 2 3H4"/>',
    "list": '<path d="M2.5 4h11M2.5 8h11M2.5 12h7"/>',
    "wire": '<path d="M2 8h3.5M10.5 8H14M5.5 5v6M10.5 5v6M5.5 6.5h5M5.5 9.5h5"/>',
    "cat": '<path d="M2.5 7V1.75l3.25 2.75h4.5l3.25-2.75V7c0 3.9-2.5 6.75-5.5 6.75S2.5 10.9 2.5 7z"/><path d="M5.75 8h.01M10.25 8h.01M7 10.5h2"/>',
    "search": '<circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5l3.5 3.5"/>',
    "wrench": '<path d="M10.5 1.75a3.75 3.75 0 0 0-3.4 5.3L2 12.15 3.85 14l5.1-5.1a3.75 3.75 0 0 0 5.3-3.4l-2.1 2.1-2.15-.6-.6-2.15z"/>',
    "gear": '<circle cx="8" cy="8" r="2.25"/><path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4"/>',
    "plus": '<path d="M8 2.5v11M2.5 8h11"/>',
}


def width(text, size=12, bold=False, mono=False):
    return len(text) * size * (0.61 if mono else 0.56 if bold else 0.535)


class D:
    def __init__(s, h, title, sub, label):
        s.h, s.aria, s.parts = h, label, []
        s.add(f'<rect x=".5" y=".5" width="{W-1}" height="{h-1}" rx="16" class="card"/>')
        s.add(f'<text x="32" y="46" class="ti">{title}</text><text x="32" y="68" class="su">{sub}</text>')

    def add(s, x):
        s.parts.append(x)

    def icon(s, name, x, y, role="n"):
        s.add(f'<g transform="translate({x} {y})" class="ic s-{role}">{ICONS[name]}</g>')

    def text(s, x, y, t, cls="s"):
        s.add(f'<text x="{x}" y="{y}" class="{cls}">{t}</text>')

    def badge(s, cx, cy, n, role="n"):
        s.add(f'<circle cx="{cx}" cy="{cy}" r="10" class="f-{"ink" if role == "ink" else role}" stroke="var(--bg)" stroke-width="2"/>'
              f'<text x="{cx}" y="{cy+4}" class="bn">{n}</text>')

    def node(s, x, y, w, h, title, sub=(), icon=None, role="n", mono=False, badge=None, center=False, panel=False):
        """Icon and title on the first line, secondary lines beneath."""
        subs = [sub] if isinstance(sub, str) else list(sub)
        cls = "panel" if panel else f"n-{role}"
        s.add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="10" class="{cls}"/>')
        tw = width(title, 13 if mono else 14, not mono, mono) + (24 if icon else 0)
        for t in subs:
            assert width(t) <= w - 20, f"sub too wide for {w}: {t!r}"
        assert tw <= w - 20, f"title too wide for {w}: {title!r}"
        block = 14 + 18 * len(subs)
        base = y + (h - block) / 2 + 12  # title baseline
        x0 = x + (w - tw) / 2 if center else x + 14
        if icon:
            s.icon(icon, x0, base - 12.5, role)
            x0 += 24
        s.text(x0, base, title, "mono t" if mono else "t")
        for i, t in enumerate(subs):
            if center:
                s.text(x + w / 2, base + 20 + 18 * i, t, "s m")
            else:
                s.text(x + 14, base + 20 + 18 * i, t, "s")
        if badge is not None:
            s.badge(x, y, badge, "ink")

    def panel(s, x, y, w, h, cap, desc=None, icon=None):
        s.add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="14" class="panel"/>')
        tx = x + 16
        if icon:
            s.icon(icon, tx, y + 14)
            tx += 24
        s.text(tx, y + 26, cap, "cap")
        if desc:
            s.text(x + 16, y + 48, desc, "s")

    def edge(s, pts, role="n", strong=False, dash=False, arrow=True, r=10):
        """Orthogonal polyline with rounded corners and a filled arrowhead."""
        d = f"M{pts[0][0]} {pts[0][1]}"
        for i in range(1, len(pts) - 1):
            (x0, y0), (x1, y1), (x2, y2) = pts[i - 1], pts[i], pts[i + 1]

            def toward(bx, by):
                dx, dy = bx - x1, by - y1
                n = max((dx * dx + dy * dy) ** 0.5, 1e-9)
                k = min(r, n / 2) / n
                return x1 + dx * k, y1 + dy * k
            (ax, ay), (bx, by) = toward(x0, y0), toward(x2, y2)
            d += f" L{ax:.1f} {ay:.1f} Q{x1} {y1} {bx:.1f} {by:.1f}"
        (px, py), (ex, ey) = pts[-2], pts[-1]
        n = ((ex - px) ** 2 + (ey - py) ** 2) ** 0.5
        ux, uy = (ex - px) / n, (ey - py) / n
        L = 9 if strong else 8
        tip = (ex - ux * L, ey - uy * L) if arrow else (ex, ey)  # the line stops at the head's base
        d += f" L{tip[0]:.1f} {tip[1]:.1f}"
        cls = f"ed s-{role}" + (" strong" if strong else "") + (" dash" if dash else "")
        s.add(f'<path d="{d}" class="{cls}"/>')
        if arrow:
            hw = L * 0.5
            s.add(f'<path d="M{ex} {ey} L{tip[0]-uy*hw:.1f} {tip[1]+ux*hw:.1f} L{tip[0]+uy*hw:.1f} {tip[1]-ux*hw:.1f} Z" class="f-{role}"/>')

    def label(s, cx, cy, t, cls="s", on="lbl", pad=6):
        """Text that sits on an edge: a background-coloured gap, no outline."""
        w = width(t) + pad * 2
        s.add(f'<rect x="{cx-w/2:.1f}" y="{cy-10}" width="{w:.1f}" height="20" rx="4" class="{on}"/>'
              f'<text x="{cx}" y="{cy+4}" class="{cls} m">{t}</text>')

    def svg(s, theme=None):
        return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {s.h}" width="{W}" height="{s.h}" role="img" aria-label="{s.aria}">\n'
                f'<title>{s.aria}</title>\n<style>{css(theme)}</style>\n' + "\n".join(s.parts) + "\n</svg>\n")

    def save(s, name):
        open(os.path.join(OUT, name), "w").write(s.svg())


# ---------------------------------------------------------------- 1. turn cycle
# Geometry is shared with scripts/make_cycle_gif.py.
TOP, NH = 104, 72
CY = TOP + NH / 2
NODES = {  # key: (x, y, w, title, sub, icon, role, badge)
    "you": (32, TOP, 148, "You", "type a message", "user", "blue", 1),
    "agent": (228, TOP, 176, "Agent", "stages it with history", "loop", "n", 2),
    "model": (452, TOP, 176, "Model", "answers or calls tools", "model", "purple", 3),
    "reply": (700, TOP, 148, "Reply", "shown to you", "check", "green", None),
    "tools": (452, 248, 176, "Tool round", "check, approve, run", "bolt", "n", 4),
}
RETURN = [(452, 284), (316, 284), (316, TOP + NH)]  # tool round -> agent


def turn_cycle(active=None, token=None, caption=None, sub="From your message to the reply. The numbers match the five steps in the text."):
    d = D(408, "One turn of Mr. Pip", sub,
          "One turn of Mr. Pip: you type a message, the agent stages it and asks the model. "
          "If the model calls tools, they are checked, approved and run, the results are committed "
          "and the model is asked again. When it answers with text only, the reply is shown.")
    d.edge([(180, CY), (228, CY)])
    d.edge([(404, CY), (452, CY)], "ink", strong=True)
    d.edge([(628, CY), (700, CY)])
    d.text(664, CY - 10, "text only", "s m")
    d.edge([(540, TOP + NH), (540, 248)], "ink", strong=True)
    d.label(540, 208, "tool calls", "si")
    d.edge(RETURN, "ink", strong=True)
    d.label(394, 284, "results", "si")
    d.badge(350, 284, 5, "ink")
    for k, (x, y, w, title, s_, icon, role, badge) in NODES.items():
        d.node(x, y, w, NH, title, s_, icon, role, badge=badge)
        if k == active:
            d.add(f'<rect x="{x-4}" y="{y-4}" width="{w+8}" height="{NH+8}" rx="13" class="ring"/>')
    if caption is None:
        d.add('<path d="M32 348H848" class="hair"/>')
        d.icon("file", 32, 366)
        d.text(56, 379, "Every step is appended to the session log.")
        d.add('<rect x="352" y="364" width="34" height="20" rx="5" class="panel"/>')
        d.text(369, 378, "Esc", "si m")
        d.text(394, 379, "cancels the turn at any point.")
    else:
        d.add('<rect x="32" y="344" width="816" height="40" rx="10" class="panel"/>')
        d.text(W / 2, 369, caption, "m")
    if token:
        d.add(f'<circle cx="{token[0]:.1f}" cy="{token[1]:.1f}" r="8" class="tok"/>')
    return d


# ---------------------------------------------------------------- 2. layers
def layers():
    d = D(680, "The parts of Mr. Pip", "Three layers. Calls go down; only an approval request comes back up.",
          "The parts of Mr. Pip. The terminal frontend calls the chat rules, which run the agent and append to the "
          "session log. The agent calls the model client and the tool registry. Read-only tools and tools that ask "
          "first act on the workspace. Approval requests travel from the tools that ask, through the chat rules, "
          "up to the terminal.")
    d.panel(32, 96, 760, 126, "TERMINAL FRONTEND", "Owns the screen, the line being typed, the cancel decision and the answer to each approval.", "term")
    for i, (t, sub) in enumerate([("Input thread", "keys or lines"), ("Chat loop", "draws, prompts, cancels"),
                                  ("Display rules", "sanitize, redact"), ("Command guard", "denylist for --purr")]):
        d.node(48 + i * 186, 158, 170, 50, t, sub)
    d.panel(32, 254, 760, 64, "CHAT RULES", "Starts and settles each turn, logs it, carries approvals, runs slash commands, counts usage.", "chat")
    d.node(32, 350, 392, 72, "Agent", "history, the inference and tool loop, the crew", "loop")
    d.node(472, 350, 320, 72, "Session log", "append-only JSON lines, ~/.mrpip/sessions", "file", panel=True)
    d.node(32, 462, 180, 72, "Model client", "one HTTP call", "wire")
    d.node(244, 462, 180, 72, "Tool registry", "validate, dispatch", "bolt")
    d.add('<rect x="460" y="450" width="344" height="96" rx="14" class="panel"/>')
    d.node(472, 462, 154, 72, "Read-only", "held by confinement", "eye", "green")
    d.node(638, 462, 154, 72, "Ask first", "act only on a yes", "shield", "amber")
    d.node(32, 574, 180, 48, "Inference service", icon="cloud", panel=True)
    d.node(472, 574, 320, 48, "Workspace (pinned directory)", icon="folder", panel=True)
    d.edge([(140, 222), (140, 254)])
    d.edge([(228, 318), (228, 350)])
    d.edge([(632, 318), (632, 350)])
    d.text(644, 338, "appends")
    d.edge([(122, 422), (122, 462)])
    d.edge([(334, 422), (334, 462)])
    d.edge([(424, 498), (460, 498)])
    d.edge([(122, 534), (122, 574)])
    d.edge([(549, 534), (549, 574)])
    d.edge([(715, 534), (715, 574)])
    # the approval path, upward
    d.edge([(792, 498), (828, 498), (828, 286), (792, 286)], "amber", dash=True)
    d.edge([(744, 254), (744, 222)], "amber", dash=True)
    d.text(732, 242, "approval prompt", "s e")
    d.add('<path d="M32 644H56" class="ed s-n"/><path d="M56 644l-7-4v8z" class="f-n"/>')
    d.text(66, 648, "call")
    d.add('<path d="M112 644H136" class="ed s-amber dash"/><path d="M136 644l-7-4v8z" class="f-amber"/>')
    d.text(146, 648, "approval request: a tool waits here for a yes, from you or from a flag you started the run with")
    return d


# ---------------------------------------------------------------- 3. approvals
def approvals():
    d = D(656, "When the model calls a tool", "Read-only tools just run. Everything else needs a yes for that exact action.",
          "Tool-call approval. Read-only tools (read_file, list_files, code_search) run without a question in the "
          "workspace; elsewhere in your home directory they ask first. bash, edit_file, web_fetch and remember ask first: by default you answer, and only y or "
          "yes approves. With --purr, edits, fetches and notes are approved automatically, and bash too unless the "
          "command guard objects, in which case you are asked. With --dangerously-purr everything is approved except "
          "a few catastrophic bash commands, which still ask. Anything not approved does not run and the "
          "model is told.")
    d.node(340, 96, 200, 48, "Tool call", icon="model", role="purple", center=True)
    d.edge([(440, 144), (440, 164), (270, 164), (270, 184)])
    d.edge([(440, 144), (440, 164), (718, 164), (718, 184)])
    d.node(140, 184, 260, 72, "Asks first", "bash, edit_file, web_fetch, remember", "shield", "amber")
    d.node(588, 184, 260, 72, "Read-only", ["read_file, list_files, code_search", "in the workspace (~/ asks first)"], "eye", "green")
    d.edge([(270, 256), (270, 296)])
    d.panel(32, 296, 720, 164, "WHO ANSWERS", "The exact command, diff or URL is shown and the answer is logged, whoever gives it.")
    d.node(48, 360, 200, 88, "You", ["asked by default,", "or when a flag asks"], "user", "blue")
    d.node(376, 360, 172, 88, "--purr", ["the rest: yes", "bash: ask the guard"], "flag", mono=True)
    d.node(564, 360, 172, 88, "--dangerously-purr", ["yes, except a few", "catastrophes"], mono=True, role="red")
    d.edge([(376, 404), (248, 404)], "amber", dash=True)
    d.text(312, 394, "guard objects", "si m")
    d.text(312, 422, "or can't parse", "s m")
    d.edge([(100, 448), (100, 524)], "red")
    d.label(100, 492, "anything else", "si")
    d.edge([(208, 448), (208, 524)], "green")
    d.label(208, 492, "y or yes", "si")
    d.edge([(462, 448), (462, 524)], "green")
    d.label(462, 492, "yes, unasked", "si")
    d.edge([(650, 448), (650, 524)], "green")
    d.label(650, 492, "yes, unasked", "si")
    d.edge([(800, 256), (800, 524)], "green")
    d.label(800, 376, "no question", "si")
    d.node(32, 524, 136, 72, "Doesn't run", "the model is told", "x", "red")
    d.node(184, 524, 664, 72, "Runs", "and the result goes back to the model", "check", "green", center=True)
    d.text(W / 2, 630, "Fails closed: no handler, a closed channel, a cancelled turn or a vanished terminal all count as not approved.", "s m")
    return d


# ---------------------------------------------------------------- 4. system prompt
def prompt():
    d = D(520, "How the system prompt is assembled", "Built once at startup, then sent with every request. It sits beside history, not in it.",
          "System prompt assembly. Five parts are joined once at startup: prompts/system.md (always), "
          "prompts/system-tools.md (tools on), an Environment section (always; with tools on it adds the approval "
          "level, CLI tools on PATH and a git snapshot), Project instructions from AGENTS.md or CLAUDE.md "
          "(tools on, 32 KiB cap), and an optional Skills section listing working skills by name and description "
          "(tools on, only when one is found). Every request carries the system prompt, the history and the tool "
          "list as separate fields.")
    rows = [("prompts/system.md", ["identity, communication, terminal writing style"], "always"),
            ("prompts/system-tools.md", ["tool rules, approvals, testing, destructive commands"], "tools on"),
            ("# Environment", ["workspace, OS, date", "tools on: approval level, CLI tools on PATH, git snapshot"], "always"),
            ("# Project instructions", ["AGENTS.md or CLAUDE.md, workspace up to the git root,", "then ~/.agents/AGENTS.md; 32 KiB cap"], "tools on"),
            ("# Skills", ["only when a skill is found in workspace", "or ~/.agents/skills/; name and description"], "tools on, sometimes")]
    d.add('<rect x="32" y="96" width="496" height="360" rx="14" class="n-n"/>')
    for i, (t, subs, tag) in enumerate(rows):
        y = 96 + i * 72
        if i:
            d.add(f'<path d="M32 {y}H528" class="hair"/>')
        d.badge(60, y + 36, i + 1, "n")
        base = y + (72 - (14 + 18 * len(subs))) / 2 + 12
        d.text(84, base, t, "mono t")
        for j, sub in enumerate(subs):
            assert width(sub) <= 428, sub
            d.text(84, base + 20 + 18 * j, sub)
        always = tag == "always"
        tw = width(tag, 11, True) + 16
        d.add(f'<rect x="{512-tw:.1f}" y="{base-14}" width="{tw:.1f}" height="20" rx="10" class="{"panel" if always else "n-amber"}"/>')
        d.text(512 - tw / 2, base, tag, "s m")
    d.panel(600, 96, 248, 360, "EVERY REQUEST CARRIES")
    d.node(616, 140, 216, 68, "System prompt", "instructions / system", "file", "purple")
    d.node(616, 232, 216, 68, "History", "messages, replies, tool calls", "list")
    d.node(616, 324, 216, 68, "Tool list", "one declaration per tool", "bolt")
    d.edge([(528, 174), (616, 174)], "ink", strong=True)
    d.text(566, 162, "joined", "si m")
    d.text(32, 488, "/new, /compact and /resume replace history; the prompt carries over. Session logs never store it.")
    return d


# ---------------------------------------------------------------- 5. history commits
def history():
    d = D(584, "What history holds during a turn", "History only ever changes to a complete state, so it can always be sent to the model again.",
          "History during a turn. While the first request is in flight the user's message exists only in a staged "
          "copy, so an error or Esc leaves history untouched. During a tool round the reply and its calls are also "
          "only staged. Once every call has a result, the message, the reply with its calls and the results are "
          "committed together. The final text reply is committed when it arrives. After Esc, the turn is kept if "
          "bash, edit_file, remember or goals ran or you already typed your next message, otherwise it is removed and the message returns to the input line.")
    X = [236, 318, 400, 498, 580]
    CW = [76, 76, 92, 76, 60]
    NAMES = ["earlier", "message", "reply + calls", "results", "reply"]
    d.text(60, 110, "MOMENT", "cap")
    d.text(236, 110, "HISTORY", "cap")
    d.add('<rect x="330" y="99" width="22" height="14" rx="4" class="n-green"/>')
    d.text(358, 110, "committed")
    d.add('<rect x="436" y="99" width="22" height="14" rx="4" class="staged"/>')
    d.text(464, 110, "staged copy only")
    d.text(664, 110, "IF IT STOPS HERE", "cap")
    rows = [  # title, sub, cells (c committed / s staged), commit mark, notes
        ("Before the turn", "you press Enter", "c", None, []),
        ("First request", "waiting on the model", "cs", None, ["Error or Esc: the staged copy", "is dropped. History is as it", "was; nothing to undo."]),
        ("Tool round", "calls run in order", "csss", None, ["Esc: a running tool cleans up", "and every call still gets a", "result, so the round commits."]),
        ("Next request", "round committed first", "cccc", 1, ["Error or Esc: the round is", "already in history, whole."]),
        ("Reply", "text only: turn done", "ccccc", 2, ["Nothing to stop: the turn is", "committed and logged."]),
    ]
    d.add(f'<path d="M44 {128+36}V{128+72*4+36}" class="hair"/>')
    for i, (t, sub, cells, mark, notes) in enumerate(rows):
        y = 128 + i * 72
        if i:
            d.add(f'<path d="M60 {y}H848" class="hair"/>')
        d.add(f'<circle cx="44" cy="{y+36}" r="5" class="f-n" stroke="var(--bg)" stroke-width="2"/>')
        d.text(60, y + 32, t, "t")
        d.text(60, y + 50, sub)
        for j, c in enumerate(cells):
            new = mark and ((mark == 1 and j in (1, 2, 3)) or (mark == 2 and j == 4))
            cls = "staged" if c == "s" else "n-green" if new else "panel"
            d.add(f'<rect x="{X[j]}" y="{y+20}" width="{CW[j]}" height="32" rx="6" class="{cls}"/>')
            d.text(X[j] + CW[j] / 2, y + 40, NAMES[j], "si m" if c == "c" else "s m")
        if mark:
            x0, x1 = (X[1], X[3] + CW[3]) if mark == 1 else (X[4], X[4] + CW[4])
            d.add(f'<path d="M{x0} {y+60}V{y+64}H{x1}V{y+60}" class="ed s-green"/>')
        for j, n in enumerate(notes):
            d.text(664, y + 41 - 9 * (len(notes) - 1) + 18 * j, n)
    d.text(X[1] + (X[3] + CW[3] - X[1]) / 2, 128 + 3 * 72 + 14, "committed together", "s m")
    d.add('<rect x="32" y="504" width="816" height="56" rx="10" class="panel"/>')
    d.add('<rect x="48" y="522" width="34" height="20" rx="5" class="card"/>')
    d.text(65, 536, "Esc", "si m")
    d.text(94, 527, "After Esc, the turn is kept if bash, edit_file, remember or goals ran, or you typed what's next.", "si")
    d.text(94, 545, "Otherwise the whole turn is removed and your message goes back to the input line.", "si")
    return d


# ---------------------------------------------------------------- 6. the crew
# Geometry is shared with scripts/make_cycle_gif.py (crew.gif).
CREW_H = 520
LEAD = (248, 96, 384, 80)  # Mr. Pip: x, y, w, h
YOU = (32, 96, 160, 80)
GOALS_X = 680
BUS_Y, CARD_Y, CARD_W, CARD_H = 216, 248, 108, 104
WS_Y = 400
CREW = [  # name, job, icon, tools, tools role (green reads, amber asks you first), reaches the workspace
    ("Socks", "scout", "search", "read-only", "green", True),
    ("Mittens", "worker", "wrench", "bash + edit", "amber", True),
    ("Garfield", "critic", "eye", "read-only", "green", True),
    ("Cheshire", "advisor", "chat", "no tools", "n", False),
    ("Stan", "observer", "check", "read-only", "green", True),
    ("Chester", "config", "gear", "edits config", "amber", True),
    ("Yours", "[members]", "plus", "read or none", "n", True),
]


def card_x(i):
    return 32 + i * (CARD_W + 10)


def card_cx(i):
    return card_x(i) + CARD_W / 2


def crew_path(i, up=False):
    """Mr. Pip down the delegate line to crew member i (or back up)."""
    pts = [(440, LEAD[1] + LEAD[3]), (440, BUS_Y), (card_cx(i), BUS_Y), (card_cx(i), CARD_Y)]
    return pts[::-1] if up else pts


def ws_path(i, up=False):
    pts = [(card_cx(i), CARD_Y + CARD_H), (card_cx(i), WS_Y)]
    return pts[::-1] if up else pts


YOU_PATH = [(YOU[0] + YOU[2], 124), (LEAD[0], 124)]
LEAD_PATH = [(LEAD[0], 148), (YOU[0] + YOU[2], 148)]
GOALS = ["Find the cause", "Fix the flaky test", "Review the fix", "Confirm it passes"]


def crew(active=(), token=None, caption=None, goals=None,
         sub="You set the goals. Mr. Pip coordinates. The crew does the work, each in a context of its own."):
    """active: names to ring ("you", "pip", "goals", "workspace" or a crew name).
    token: one point, or a list of them for crew members working at once.
    goals: one mark per goal, "done", "active" or "open"; None hides the list's marks."""
    d = D(CREW_H, "Mr. Pip and his crew", sub,
          "Mr. Pip and his crew. You talk only to Mr. Pip, the lead, who holds the goals. He delegates with a brief "
          "to six crew members, or to your own: Socks scouts, Mittens runs commands and edits files, Garfield "
          "critiques, Cheshire advises, Stan confirms each goal is done and Chester changes the config. Each works "
          "in its own context, on its own model if you set one, and only its report comes back. Mittens' and "
          "Chester's commands and edits ask you first. Everyone but Cheshire reads the workspace.")
    ring = lambda x, y, w, h: d.add(f'<rect x="{x-4}" y="{y-4}" width="{w+8}" height="{h+8}" rx="13" class="ring"/>')
    # you and the lead
    x, y, w, h = YOU
    d.node(x, y, w, h, "You", ["goals, decisions,", "y/n on each action"], "user", "blue")
    if "you" in active:
        ring(*YOU)
    x, y, w, h = LEAD
    d.add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="10" class="n-n" style="stroke:var(--ink);stroke-width:2"/>')
    d.icon("cat", x + 16, y + 18)
    d.text(x + 40, y + 31, "Mr. Pip", "t")
    d.text(x + 104, y + 31, "the lead", "s")
    d.text(x + 16, y + 52, "talks to you, holds the goals, sends")
    d.text(x + 16, y + 68, "the work to his crew and checks it")
    if "pip" in active:
        ring(*LEAD)
    d.edge(YOU_PATH)
    d.edge(LEAD_PATH)
    # goals
    gh = 24 + 18 * len(GOALS) + 12
    d.add(f'<rect x="{GOALS_X}" y="96" width="168" height="{gh}" rx="10" class="panel"/>')
    d.text(GOALS_X + 14, 116, "GOALS", "cap")
    marks = goals or ["open"] * len(GOALS)
    for i, (g, m) in enumerate(zip(GOALS, marks)):
        gy = 138 + 18 * i
        glyph, cls = {"done": ("✓", "c-green"), "active": ("●", "c-amber"), "open": ("○", "c-n")}[m]
        d.text(GOALS_X + 14, gy, glyph, cls)
        d.text(GOALS_X + 32, gy, g, "si" if m != "open" else "s")
    d.add(f'<path d="M{LEAD[0]+LEAD[2]} 136H{GOALS_X}" class="ed s-n dash"/>')
    if "goals" in active:
        ring(GOALS_X, 96, 168, gh)
    # the delegate line
    d.add(f'<path d="M440 {LEAD[1]+LEAD[3]}V{BUS_Y}M{card_cx(0)} {BUS_Y}H{card_cx(len(CREW)-1)}" class="ed s-n"/>')
    for i in range(len(CREW)):
        d.edge([(card_cx(i), BUS_Y), (card_cx(i), CARD_Y)])
    d.label(500, BUS_Y - 18, "delegate", "si", on="lbl", pad=4)
    # the crew
    for i, (name, job, icon, tools, trole, reads) in enumerate(CREW):
        x = card_x(i)
        mine = name == "Yours"
        d.add(f'<rect x="{x}" y="{CARD_Y}" width="{CARD_W}" height="{CARD_H}" rx="10" class="{"staged" if mine else "n-n"}"/>')
        tw = width(name, 14, True) + 22
        assert tw <= CARD_W - 16, name
        x0 = x + (CARD_W - tw) / 2
        d.icon(icon, x0, CARD_Y + 18)
        d.text(x0 + 22, CARD_Y + 31, name, "t")
        d.text(x + CARD_W / 2, CARD_Y + 52, job, "mono s m" if mine else "s m")
        pw = width(tools, 12) + 16
        assert pw <= CARD_W - 12, tools
        cls = "panel" if trole == "n" else f"n-{trole}"
        d.add(f'<rect x="{x + (CARD_W - pw) / 2:.1f}" y="{CARD_Y + 66}" width="{pw:.1f}" height="22" rx="11" class="{cls}"/>')
        d.text(x + CARD_W / 2, CARD_Y + 81, tools, f"si m c-{trole}" if trole != "n" else "si m")
        if reads:
            role = "amber" if trole == "amber" else "green" if trole == "green" else "n"
            d.edge(ws_path(i), role, dash=mine)
        if name.lower() in active:
            ring(x, CARD_Y, CARD_W, CARD_H)
    d.text(card_cx(3), WS_Y - 18, "works from the chat", "s m")
    # workspace
    d.add(f'<rect x="32" y="{WS_Y}" width="816" height="44" rx="10" class="panel"/>')
    d.icon("folder", 312, WS_Y + 14)
    d.text(336, WS_Y + 27, "Your workspace, and ~/ after a yes", "t")
    if "workspace" in active:
        ring(32, WS_Y, 816, 44)
    if caption is None:
        d.add('<rect x="32" y="470" width="22" height="14" rx="7" class="n-amber"/>')
        d.text(62, 481, "asks you first")
        d.add('<rect x="170" y="470" width="22" height="14" rx="7" class="n-green"/>')
        d.text(200, 481, "reads without asking")
        d.text(848, 481, "Each works in its own context, on its own model if you set one; only its report comes back.", "s e")
    else:
        d.add('<rect x="32" y="464" width="816" height="40" rx="10" class="panel"/>')
        d.text(W / 2, 489, caption, "m")
    for t in ([token] if token and isinstance(token[0], (int, float)) else token or []):
        d.add(f'<circle cx="{t[0]:.1f}" cy="{t[1]:.1f}" r="8" class="tok"/>')
    return d


if __name__ == "__main__":
    turn_cycle().save("agent-loop.svg")
    layers().save("layers.svg")
    approvals().save("approvals.svg")
    prompt().save("prompt.svg")
    history().save("history.svg")
    crew().save("crew.svg")

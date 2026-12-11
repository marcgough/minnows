"""Builds ui/bar.html and ui/fish.svg for MINNOWS from branding/minnows-header.svg.

Every position is taken from that file. One point in the file is K logical
pixels in the app; the file's left and top edges sit at X0 and YT.
"""
import re, sys
from fontTools.ttLib import TTFont
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.boundsPen import BoundsPen

repo = sys.argv[1]
K = 2.7773 / 1.5
X0, YT, XR = 124.510, 521.016, 720.600
BAR = 73
src = open("minnows-header.svg", encoding="utf-8").read()

def px(pt_x): return (pt_x - X0) * K
def n(v): return f"{v:.3f}".rstrip("0").rstrip(".")

def box(left, width, height, right_anchored=False):
    """viewBox for a piece `width` px wide whose left edge is `left` px from
    the window's left edge (or, right-anchored, whose right edge is `left` px
    from the window's right edge)."""
    minx = (XR - (left + width) / K) if right_anchored else (X0 + left / K)
    return f'viewBox="{n(minx)} {n(-YT)} {n(width / K)} {n(height / K)}" width="{n(width)}" height="{n(height)}"'

# --- the fish -------------------------------------------------------------
g0 = src.index('<g id="Group"'); g1 = src.index("</g>", g0) + 4
fish = src[g0:g1]
FISH_W = 74
open(repo + r"\ui\fish.svg", "w", encoding="utf-8", newline="\n").write(
    f'<svg xmlns="http://www.w3.org/2000/svg" {box(0, FISH_W, BAR)}>\n<g transform="scale(1 -1)">\n{fish}\n</g>\n</svg>\n')

# --- icons, as outlines of the glyphs the artwork uses -----------------------------
def glyph(fontfile, code, x, y, size):
    f = TTFont(fontfile); gs = f.getGlyphSet(); name = f.getBestCmap()[code]
    pen = SVGPathPen(gs); gs[name].draw(pen)
    bp = BoundsPen(gs); gs[name].draw(bp)
    s = size / f["head"].unitsPerEm
    b = bp.bounds
    bounds = (x + b[0] * s, y + b[1] * s, x + b[2] * s, y + b[3] * s)
    return f'<path transform="translate({x} {y}) scale({s:.6f})" d="{pen.getCommands()}"/>', bounds

icon_at = [tuple(map(float, m)) for m in re.findall(r'<text [^>]*translate\(([\d.]+) ([\d.]+)\)[^>]*font-size="11\.6"[^>]*/>', src)]
label_at = {m[2]: (float(m[0]), float(m[1])) for m in re.findall(r'translate\(([\d.]+) ([\d.]+)\)[^>]*font-size="7"[^>]*><tspan x="0" y="0">(\w+)</tspan>', src)}
seps = [float(v) for v in re.findall(r'<path d="M ([\d.]+),506\.174 L', src)]
assert len(icon_at) == 4 and len(label_at) == 4 and len(seps) == 4, (icon_at, label_at, seps)

# The functions, left to right. Each one takes its spacing from a function in
# the artwork (Files, Pin, Back, Refresh): the gap from the rule to the icon,
# from the icon to the label, and after the label.
specs = [
    ("local", "Computer Access", "MaterialIcons.ttf", 0xE2C7, "Computer Access: let Muse reach folders on this PC", "Files", None),
    ("tailscale", "Tailscale", "FontAwesome.ttf", 0xF0E8, "Connect this PC to your Tailscale network", "Back", 0xF060),
    ("screenshots", "Screenshots", "FontAwesome.ttf", 0xF030, "Let Muse take a screenshot of this PC", "Refresh", 0xF079),
    ("pin", "Pin", "FontAwesome.ttf", 0xF08D, "Keep MINNOWS above your other windows", "Pin", None),
]
mont = TTFont("Montserrat-SemiBold.ttf"); cmap = mont.getBestCmap(); hmtx = mont["hmtx"]
def width(text): return sum(hmtx[cmap[ord(c)]][0] / 1000 * 7 + 0.28 for c in text)
fa = TTFont("FontAwesome.ttf"); fa_cmap = fa.getBestCmap()
def icon_w(code): return fa["hmtx"][fa_cmap[code]][0] * 11.6 / fa["head"].unitsPerEm

# The artwork's own spacing for each of its functions.
art = {}
for i, name in enumerate(("Files", "Pin", "Back", "Refresh")):
    lead = icon_at[i][0] - seps[i]
    after = seps[i + 1] - (label_at[name][0] + width(name)) if i < 2 else lead
    art[name] = dict(lead=lead, to_label=label_at[name][0] - icon_at[i][0], after=after,
                     icon_y=icon_at[i][1], label_y=label_at[name][1])

# Lay them out one after another from the artwork's first rule. A wider icon
# moves its label along; the last function ends the same distance after its
# label as its icon sits after the rule.
edges = [seps[0]]
icon_at, label_at = [], {}
for k, (bid, label, font, code, tip, model, old_code) in enumerate(specs):
    t = art[model]
    start = edges[-1]
    ix = start + t["lead"]
    to_label = t["to_label"] + (icon_w(code) - icon_w(old_code) if old_code else 0)
    icon_at.append((ix, t["icon_y"]))
    label_at[label] = (ix + to_label, t["label_y"])
    after = t["lead"] if k == len(specs) - 1 else t["after"]
    edges.append(label_at[label][0] + width(label) + after)
seps = edges[:4]

# Positions go in the style sheet, not in style="" attributes: the app's
# content security policy blocks inline style attributes.
places = []
buttons = []
for i, (bid, label, font, code, tip, _, _) in enumerate(specs):
    left, right = px(edges[i]), px(edges[i + 1])
    path, b = glyph(font, code, icon_at[i][0], icon_at[i][1], 11.6)
    lx, ly = label_at[label]
    places.append(f"#{bid} {{ left: {n(left)}px; width: {n(right - left)}px; }}")
    extra = ""
    if bid in ("local", "tailscale", "screenshots"):
        extra = f'<circle class="light" cx="{n(b[2] + 0.5)}" cy="{n(b[3] + 0.3)}" r="1.9"/>'
    buttons.append(
        f'    <button class="fn" id="{bid}" title="{tip}">'
        f'<svg {box(left, right - left, BAR - 1)} aria-hidden="true"><g transform="scale(1 -1)">{path}{extra}'
        f'<text transform="translate({lx} {ly}) scale(1 -1)" class="label">{label}</text></g></svg></button>')

rules = "".join(f'<path d="M {s},506.174 L {s},496.43"/>' for s in seps)
FUNCS_W = px(edges[-1])
SHIFT = px(seps[0]) - (FISH_W + 10)

# --- window buttons ---------------------------------------------------------
m = re.search(r'translate\(([\d.]+) ([\d.]+)\)[^>]*font-size="13\.24"', src); min_at = (float(m[1]), float(m[2]))
m = re.search(r'<rect x="-3.031"[^>]*translate\(([\d.]+) ([\d.]+)\)', src); max_at = (float(m[1]), float(m[2]))
us = hmtx[cmap[ord("_")]][0] / 1000 * 13.24
centres = [min_at[0] + us / 2, max_at[0], (705.273 + 709.592) / 2]
c = [(XR - v) * K for v in centres]                       # px from the right edge
cut = [0, (c[2] + c[1]) / 2, (c[1] + c[0]) / 2, c[0] + (c[0] - c[1]) / 2]
WIN_H = round(2 * (YT - max_at[1]) * K)
draw = {
    "min": f'<text transform="translate({min_at[0]} {min_at[1]}) scale(1 -1)" class="under">_</text>',
    "max": f'<rect x="{max_at[0] - 3.063}" y="{max_at[1] - 3.031}" width="6.126" height="6.062" rx="0.8574"/>',
    "close": '<path d="M 705.273,503.764 L 709.592,508.083"/><path d="M 705.272,508.084 L 709.592,503.764"/>',
}
wins = []
for j, (wid, name) in enumerate((("min", "Minimise"), ("max", "Maximise"), ("close", "Close"))):
    r0, r1 = cut[2 - j], cut[3 - j]
    places.append(f"#{wid} {{ right: {n(r0)}px; width: {n(r1 - r0)}px; }}")
    wins.append(f'    <button class="win" id="{wid}" aria-label="{name}">'
                f'<svg {box(r0, r1 - r0, WIN_H, True)} aria-hidden="true"><g transform="scale(1 -1)">{draw[wid]}</g></svg></button>')

WORD_L, WORD_W = FISH_W, px(seps[0]) - FISH_W - 6
html = f'''<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>MINNOWS</title>
<style>
  /* Prompt SemiBold (Cadson Demak) and Montserrat SemiBold (The Montserrat
     Project Authors), both under the SIL Open Font Licence 1.1. */
  @font-face {{ font-family: "Prompt SB"; src: url("fonts/Prompt-SemiBold.ttf") format("truetype"); }}
  @font-face {{ font-family: "Montserrat SB"; src: url("fonts/Montserrat-SemiBold.ttf") format("truetype"); }}

  /* This file is generated from the artwork (branding/minnows-header.svg).
     Every drawing below keeps that file's own coordinates: one point there is
     {K:.5f} px here. Do not nudge anything by eye. */
  :root {{ --bar: #f2f2f0; --ink: #000000; --text: #010101; }}
  html, body {{ margin: 0; height: 100%; overflow: hidden; }}
  body {{
    position: relative; background: var(--bar); color: var(--ink);
    border-bottom: 1px solid var(--ink); box-sizing: border-box;
    user-select: none; -webkit-user-select: none; cursor: default;
  }}
  svg {{ display: block; overflow: visible; }}
  .fish, .word, .funcs, .rules {{ position: absolute; left: 0; top: 0; pointer-events: none; }}
  .word {{ left: {n(WORD_L)}px; }}
  .word text {{ fill: var(--ink); }}
  .name {{ font-family: "Prompt SB"; font-size: 20.378px; letter-spacing: 0.0755em; }}
  .tag {{ font-family: "Montserrat SB"; font-size: 4.6234px; letter-spacing: 0.06em; }}
  .funcs {{ width: {n(FUNCS_W)}px; height: {BAR - 1}px; }}
  .rules path {{ stroke: var(--ink); stroke-width: 0.5; shape-rendering: crispEdges; }}

  /* One function of the app. No change when pointed at. */
  button {{ position: absolute; top: 0; border: 0; padding: 0; margin: 0; background: transparent; color: var(--text); }}
  .fn {{ height: {BAR - 1}px; pointer-events: auto; cursor: pointer; }}
  .fn svg, .win svg {{ fill: currentColor; }}
  .label {{ font-family: "Montserrat SB"; font-size: 7px; letter-spacing: 0.04em; }}
  /* A function that is switched on is shown reversed. */
  .fn.on {{ background: var(--ink); color: var(--bar); }}
  /* The green light: Computer Access is on, Tailscale is connected, or
     screenshots are on. */
  .light {{ display: none; fill: #22b04b; stroke: var(--bar); stroke-width: 0.6; }}
  .fn.live .light {{ display: inline; }}
  button:focus-visible {{ outline: 2px solid var(--ink); outline-offset: -3px; }}

  .win {{ height: {WIN_H}px; color: var(--ink); background: var(--bar); }}
  .win rect, .win path {{ fill: none; stroke: currentColor; stroke-width: 1; stroke-linecap: round; stroke-linejoin: round; }}
  {(chr(10) + "  ").join(places)}
  .under {{ font-family: "Montserrat SB"; font-size: 13.24px; letter-spacing: 0.04em; }}
  .win:hover {{ background: var(--ink); color: var(--bar); }}

  /* When the window is too narrow for everything, the name goes and the
     functions move up beside the fish. */
  @media (max-width: {round(FUNCS_W + cut[3] + 8)}px) {{
    .word {{ display: none; }}
    .funcs {{ transform: translateX(-{n(SHIFT)}px); }}
  }}
</style>
</head>
<body>
  <img class="fish" src="fish.svg" width="{FISH_W}" height="{BAR}" alt="">
  <svg class="word" {box(WORD_L, WORD_W, BAR)} role="img" aria-label="MINNOWS. Brings Muse to Windows and Linux."><g transform="scale(1 -1)">
    <text transform="translate(170.266 496.85) scale(1 -1)" class="name">MINNOWS</text>
    <text transform="translate(174.709 489.335) scale(1 -1)" class="tag">BRINGS MUSE TO WINDOWS &amp; LINUX</text>
  </g></svg>
  <div class="funcs">
    <svg class="rules" {box(0, FUNCS_W, BAR - 1)} aria-hidden="true"><g transform="scale(1 -1)">{rules}</g></svg>
{chr(10).join(buttons)}
  </div>
{chr(10).join(wins)}
<script>
  const send = (action) => window.__TAURI_INTERNALS__.invoke('bar_action', {{ action }});
  // Every action answers with what is switched on, so the bar can show it.
  const show = (state) => {{
    if (!state) return;
    document.getElementById('pin').classList.toggle('on', state.pinned);
    document.getElementById('pin').setAttribute('aria-pressed', state.pinned);
    document.getElementById('local').classList.toggle('live', state.sharing);
    for (const id of ['tailscale', 'screenshots']) {{
      document.getElementById(id).classList.toggle('live', state[id]);
    }}
  }};
  for (const id of ['local', 'tailscale', 'screenshots', 'pin', 'min', 'max', 'close']) {{
    document.getElementById(id).addEventListener('click', () => send(id).then(show));
  }}
  const check = () => send('state').then(show).catch(() => {{}});
  check();
  setInterval(check, 3000);
  // Anywhere that is not a button moves the window; a double click maximises.
  document.addEventListener('mousedown', (e) => {{
    if (e.button !== 0 || e.target.closest('button')) return;
    send(e.detail === 2 ? 'max' : 'drag');
  }});
  document.addEventListener('contextmenu', (e) => e.preventDefault());
</script>
</body>
</html>
'''
open(repo + r"\ui\bar.html", "w", encoding="utf-8", newline="\n").write(html)
print("funcs width", FUNCS_W, "shift", SHIFT, "win cuts", cut, "win h", WIN_H, "edges px", [px(e) for e in edges])

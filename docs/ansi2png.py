#!/usr/bin/env python3
"""Render a `tmux capture-pane -e` dump (text + SGR colour escapes) to PNG.

Nothing is drawn by hand: every cell comes from the captured terminal output.
Usage: ansi2png.py in.ansi out.png
"""
import re
import sys
from PIL import Image, ImageDraw, ImageFont

FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
FONT_B = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf"
SIZE = 15
DEF_FG, DEF_BG = (208, 208, 208), (17, 19, 24)
BASE16 = [
    (0, 0, 0), (205, 49, 49), (13, 188, 121), (229, 229, 16), (36, 114, 200), (188, 63, 188), (17, 168, 205), (229, 229, 229),
    (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67), (59, 142, 234), (214, 112, 214), (41, 184, 219), (255, 255, 255),
]


def xterm256(n):
    if n < 16:
        return BASE16[n]
    if n < 232:
        n -= 16
        steps = [0, 95, 135, 175, 215, 255]
        return (steps[n // 36], steps[(n // 6) % 6], steps[n % 6])
    v = 8 + (n - 232) * 10
    return (v, v, v)


def new_state():
    return {"fg": None, "bg": None, "bold": False, "ul": False, "rev": False}


def parse(line, st):
    """Yield (char, fg, bg, bold, underline) per cell. tmux only emits SGR on
    changes, so `st` carries attributes across lines."""
    pos = 0
    for m in re.finditer(r"\x1b\[([0-9;:]*)m|([^\x1b])", line):
        if m.group(2) is not None:
            fg, bg = st["fg"], st["bg"]
            if st["rev"]:
                fg, bg = (bg or DEF_BG), (fg or DEF_FG)
            yield m.group(2), fg, bg, st["bold"], st["ul"]
            continue
        codes = [int(c) if c else 0 for c in re.split("[;:]", m.group(1) or "0")]
        i = 0
        while i < len(codes):
            c = codes[i]
            if c == 0:
                st.update(fg=None, bg=None, bold=False, ul=False, rev=False)
            elif c == 1:
                st["bold"] = True
            elif c == 22:
                st["bold"] = False
            elif c == 4:
                st["ul"] = True
            elif c == 24:
                st["ul"] = False
            elif c == 7:
                st["rev"] = True
            elif c == 27:
                st["rev"] = False
            elif 30 <= c <= 37:
                st["fg"] = BASE16[c - 30]
            elif 90 <= c <= 97:
                st["fg"] = BASE16[c - 90 + 8]
            elif 40 <= c <= 47:
                st["bg"] = BASE16[c - 40]
            elif 100 <= c <= 107:
                st["bg"] = BASE16[c - 100 + 8]
            elif c == 39:
                st["fg"] = None
            elif c == 49:
                st["bg"] = None
            elif c in (38, 48) and i + 1 < len(codes):
                key = "fg" if c == 38 else "bg"
                if codes[i + 1] == 5 and i + 2 < len(codes):
                    st[key] = xterm256(codes[i + 2])
                    i += 2
                elif codes[i + 1] == 2 and i + 4 < len(codes):
                    st[key] = tuple(codes[i + 2:i + 5])
                    i += 4
            i += 1


def main(src, dst):
    lines = open(src, encoding="utf-8").read().rstrip("\n").split("\n")
    font = ImageFont.truetype(FONT, SIZE)
    bold = ImageFont.truetype(FONT_B, SIZE)
    # DejaVu Sans Mono has no braille (spinner) glyphs; DejaVu Sans does.
    alt = ImageFont.truetype(FONT.replace("SansMono", "Sans"), SIZE)
    cw = round(font.getlength("M"))
    asc, desc = font.getmetrics()
    ch = asc + desc  # box-drawing glyphs span exactly this, so borders join
    cols = max(sum(1 for _ in parse(l, new_state())) for l in lines)
    # Margin colour = background of the first cell on row 2 (the main frame).
    cells = list(parse(lines[1], new_state())) if len(lines) > 1 else []
    margin = (cells[0][2] if cells and cells[0][2] else DEF_BG)
    img = Image.new("RGB", (cols * cw + 16, len(lines) * ch + 16), margin)
    d = ImageDraw.Draw(img)
    st = new_state()
    for y, line in enumerate(lines):
        for x, (c, fg, bg, b, ul) in enumerate(parse(line, st)):
            px, py = 8 + x * cw, 8 + y * ch
            if bg:
                d.rectangle([px, py, px + cw - 1, py + ch - 1], fill=bg)
            if c != " ":
                f = alt if 0x2800 <= ord(c) <= 0x28FF else (bold if b else font)
                d.text((px, py), c, font=f, fill=fg or DEF_FG)
            if ul:
                d.line([px, py + ch - 2, px + cw - 1, py + ch - 2], fill=fg or DEF_FG)
    img.save(dst)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])

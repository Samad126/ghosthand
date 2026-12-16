#!/usr/bin/env python3
"""Draws packaging/icon.png: the title bar's bone-coloured dot on the app's dark background.

Run it again after changing the colours; the release workflow only uses the PNG it produced.
"""
from PIL import Image, ImageDraw

SIZE = 1024
BG = (0x14, 0x15, 0x17, 255)
BONE = (0xE3, 0xDF, 0xD3, 255)

# Draw at 4x and shrink, for smooth edges.
S = SIZE * 4
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
margin = int(S * 0.06)
d.rounded_rectangle([margin, margin, S - margin, S - margin], radius=int(S * 0.22), fill=BG)
r = int(S * 0.20)
c = S // 2
d.ellipse([c - r, c - r, c + r, c + r], fill=BONE)
icon = img.resize((SIZE, SIZE), Image.LANCZOS)
icon.save("packaging/icon.png")
# Windows .ico with the sizes Explorer, the taskbar and the Start menu ask for.
icon.save("packaging/icon.ico", sizes=[(s, s) for s in (16, 24, 32, 48, 64, 128, 256)])

"""Prints the centre of the start screen's purple button ("button") or of the
first workspace's badge ("badge") in a screenshot: the first horizontal band
of #6b53d4 pixels with the right shape."""
import sys
from PIL import Image

image = Image.open(sys.argv[1]).convert("RGB")
kind = sys.argv[2]
width, height = image.size
pixels = image.load()

def purple(x, y):
    r, g, b = pixels[x, y]
    return abs(r - 0x6B) < 12 and abs(g - 0x53) < 12 and abs(b - 0xD4) < 12

rows = []
for y in range(height):
    xs = [x for x in range(0, width, 2) if purple(x, y)]
    rows.append((min(xs), max(xs)) if len(xs) > 8 else None)

bands, start = [], None
for y, row in enumerate(rows + [None]):
    if row and start is None:
        start = y
    if not row and start is not None:
        bands.append((start, y - 1))
        start = None

for top, bottom in bands:
    left = min(rows[y][0] for y in range(top, bottom + 1))
    right = max(rows[y][1] for y in range(top, bottom + 1))
    w, h = right - left, bottom - top
    if kind == "button" and w > 200 and 30 < h < 80:
        print((left + right) // 2, (top + bottom) // 2)
        sys.exit(0)
    if kind == "badge" and 30 < w < 50 and 30 < h < 50:
        print((left + right) // 2, (top + bottom) // 2)
        sys.exit(0)
sys.exit("not found: " + kind)

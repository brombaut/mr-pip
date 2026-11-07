# Cut the white background out of the mascot render: flood from corners,
# then colour-to-alpha (vs white) on the flood edge and the floor shadow.
import sys
from PIL import Image, ImageDraw, ImageFilter
src = Image.open(sys.argv[1]).convert('RGB'); w, h = src.size
f = src.copy()
for p in [(0,0),(w-1,0),(0,h-1),(w-1,h-1)]:
    ImageDraw.floodfill(f, p, (255,0,255), thresh=40)
flood = Image.new('L', (w,h)); fl, fp = flood.load(), f.load()
for y in range(h):
    for x in range(w):
        if fp[x,y] == (255,0,255): fl[x,y] = 255
edge = flood.filter(ImageFilter.MaxFilter(5))      # flood + 2px fringe
out = Image.new('RGBA', (w,h)); op, sp, ep = out.load(), src.load(), edge.load()
for y in range(h):
    for x in range(w):
        r, g, b = sp[x,y]
        grey = max(r,g,b) - min(r,g,b) < 28 and min(r,g,b) > 150
        if ep[x,y] or (y > 1100 and grey):         # ponytail: y>1100 = floor band of this render only
            a = 255 - min(r,g,b)
            if a == 0: op[x,y] = (0,0,0,0); continue
            k = 255 / a
            op[x,y] = tuple(max(0, min(255, round(255 - (255-c)*k))) for c in (r,g,b)) + (a,)
        else:
            op[x,y] = (r,g,b,255)
out.save(sys.argv[2])

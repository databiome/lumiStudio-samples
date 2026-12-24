"""Draws Ziome's icons and writes them in the sizes each system wants: python design/make.py"""
import io, math
from pathlib import Path
import cairosvg
from PIL import Image

HERE = Path(__file__).parent
OUT = HERE.parent / 'app' / 'icons'


def squircle(cx, cy, r, n=5.0, steps=180):
    pts = []
    for i in range(steps):
        t = 2 * math.pi * i / steps
        c, s = math.cos(t), math.sin(t)
        pts.append((cx + r * math.copysign(abs(c) ** (2 / n), c), cy + r * math.copysign(abs(s) ** (2 / n), s)))
    return 'M' + 'L'.join(f'{x:.1f} {y:.1f}' for x, y in pts) + 'Z'


def teeth(cx, top, count, step, w, h, gap, fill):
    """rounded teeth, left and right in turn"""
    out = []
    for i in range(count):
        x = cx - w - gap / 2 if i % 2 == 0 else cx + gap / 2
        out.append(f'<rect x="{x:.1f}" y="{top + i * step:.1f}" width="{w}" height="{h}" rx="{h / 2}" fill="{fill}"/>')
    return ''.join(out)


def leaf(cx, top, size, fill, vein):
    """the pull: one leaf hanging from the last tooth"""
    w, h = size * .62, size
    body = f'M{cx} {top}C{cx + w * .95} {top + h * .22} {cx + w * .85} {top + h * .78} {cx} {top + h}C{cx - w * .85} {top + h * .78} {cx - w * .95} {top + h * .22} {cx} {top}Z'
    v = size * .05
    veins = f'M{cx} {top + h * .2}V{top + h * .8}'
    for y in (.44, .6):
        veins += f'M{cx} {top + h * (y + .1)}L{cx + w * .27} {top + h * (y - .02)}M{cx} {top + h * (y + .1)}L{cx - w * .27} {top + h * (y - .02)}'
    return f'<path d="{body}" fill="{fill}"/><path d="{veins}" stroke="{vein}" stroke-width="{v:.1f}" stroke-linecap="round" fill="none"/>'


def app():
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#37b98a"/><stop offset="1" stop-color="#0b6b50"/></linearGradient></defs>
<path d="{squircle(512, 512, 412)}" fill="url(#g)"/>
{teeth(512, 176, 7, 46, 84, 28, 8, '#ffffff')}
{leaf(512, 486, 350, '#ffffff', '#0f7a5b')}
</svg>'''


def page(label='ZIP', color='#0f7a5b', small=False):
    """a page of paper, closed with the zipper"""
    x0, x1, y0, y1, fold, r = 192, 832, 64, 960, 176, 44
    paper = (f'M{x0 + r} {y0}H{x1 - fold}L{x1} {y0 + fold}V{y1 - r}Q{x1} {y1} {x1 - r} {y1}H{x0 + r}Q{x0} {y1} {x0} {y1 - r}V{y0 + r}Q{x0} {y0} {x0 + r} {y0}Z')
    corner = f'M{x1 - fold} {y0}V{y0 + fold - r}Q{x1 - fold} {y0 + fold} {x1 - fold + r} {y0 + fold}H{x1}Z'
    zipper = teeth(512, 88, 5, 74, 118, 48, 6, color) if small else teeth(512, 96, 8, 44, 74, 26, 8, color)
    pull = leaf(512, 454, 300, color, '#ffffff') if small else leaf(512, 450, 262, color, '#ffffff')
    text = '' if small else (f'<text x="512" y="878" text-anchor="middle" font-family="Noto Sans CJK KR, Helvetica, Arial, sans-serif" font-weight="700" '
                             f'font-size="118" letter-spacing="10" fill="#4b5a55">{label}</text>')
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
<defs><linearGradient id="p" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ffffff"/><stop offset="1" stop-color="#eef3f1"/></linearGradient></defs>
<path d="{paper}" fill="url(#p)" stroke="#b9c6c1" stroke-width="{16 if small else 8}" stroke-linejoin="round"/>
<path d="{corner}" fill="#d5dfdb"/>
{zipper}{pull}{text}
</svg>'''


def png(svg, size):
    return Image.open(io.BytesIO(cairosvg.svg2png(svg.encode(), output_width=size, output_height=size))).convert('RGBA')


def sets(name, large, small):
    of = lambda n: png(small if n <= 48 else large, n)
    of(1024).save(OUT / f'{name}.png')
    ico = [of(n) for n in (16, 20, 24, 32, 40, 48, 64, 128, 256)]
    ico[-1].save(OUT / f'{name}.ico', sizes=[i.size for i in ico], append_images=ico[:-1])
    icns = [of(n) for n in (16, 32, 64, 128, 256, 512, 1024)]
    icns[-1].save(OUT / f'{name}.icns', append_images=icns[:-1])


if __name__ == '__main__':
    OUT.mkdir(parents=True, exist_ok=True)
    (HERE / 'app.svg').write_text(app())
    (HERE / 'zip.svg').write_text(page())
    (HERE / 'zip-small.svg').write_text(page(small=True))
    sets('icon', app(), app())
    sets('zip', page(), page(small=True))
    for n in (32, 128, 256):
        png(app(), n).save(OUT / f'{n}x{n}.png')
    mark = f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="354 166 316 686">{teeth(512, 176, 7, 46, 84, 28, 8, "currentColor")}{leaf(512, 486, 350, "currentColor", "var(--surface, #fff)")}</svg>'
    (HERE.parent / 'ui').mkdir(exist_ok=True)
    (HERE.parent / 'ui' / 'mark.svg').write_text(mark)

"""Draws BioZip's icons and writes them in the sizes each system wants: python design/make.py

The idea: a small biome sealed in a jar. The colour says the family of the format, the label its name.
Needs cairosvg, Pillow, fonttools and brotli."""
import colorsys, io, json, math, shutil
from pathlib import Path
import cairosvg
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont
from PIL import Image

HERE = Path(__file__).parent
ROOT = HERE.parent
OUT = ROOT / 'app' / 'icons'

# family: light, colour, dark, extensions
FAMILIES = {
    'zip': ('#8cc4ff', '#2f86f0', '#1450a8', 'zip'),
    'zipx': ('#a9b4ff', '#5a68ea', '#3036a0', 'zipx'),
    '7z': ('#8fe3b4', '#24a86b', '#0b6b45', '7z lzma'),
    'rar': ('#d3b0ff', '#8d4fe0', '#5a2399', 'rar'),
    'alz': ('#ffe08a', '#f0ad18', '#94620a', 'alz alx bh'),
    'egg': ('#ffc794', '#f28433', '#a34a0c', 'egg'),
    'tar': ('#8fe4e0', '#1fa5a5', '#0c6468', 'tar tgz tbz tbz2 txz tzst'),
    'one': ('#b9c9d9', '#64819e', '#37506a', 'gz bz bz2 xz zst z'),
    'disc': ('#ffb0cd', '#e44d86', '#97224f', 'iso udf wim img bin nrg lcd'),
    'app': ('#a5dcf5', '#2f9fcb', '#125f82', 'cab jar war ear apk ipa deb rpm'),
    'old': ('#f7b5a5', '#d9583f', '#8c2c1b', 'ace arj arc lzh lha ha ice zoo pak'),
    'mail': ('#d5c9b8', '#9a8468', '#5f4e38', 'b64 bhx hqx mim uue xxe enc'),
    'part': ('#cfd4d2', '#84908c', '#4b5652', '001 z00 etc'),
}


def deeper(color, light, colour):
    """the same hue, a step darker and fuller"""
    h, l, s = colorsys.rgb_to_hls(*(int(color[i:i + 2], 16) / 255 for i in (1, 3, 5)))
    return '#' + ''.join(f'{round(v * 255):02x}' for v in colorsys.hls_to_rgb(h, l * light, max(s, min(.8, s * colour))))


COLORS = {e: (deeper(f[0], .84, 1.12), deeper(f[1], .86, 1.14), deeper(f[2], .84, 1.1)) for f in FAMILIES.values() for e in f[3].split()}
# what BioZip opens and offers itself for
OPENS = 'zip 7z rar alz egg tar tgz gz txz xz tzst zst tbz bz2 cab iso deb rpm'.split()

FONT = instantiateVariableFont(TTFont(ROOT / 'ui' / 'fonts' / 'PretendardGOVVariable.woff2'), {'wght': 800})
GLYPHS, CMAP, CAP = FONT.getGlyphSet(), FONT.getBestCmap(), FONT['OS/2'].sCapHeight


def text(s, cx, cy, width, height, fill):
    """letters as shapes, as large as the box allows: no font needed where it is shown"""
    names = [CMAP[ord(c)] for c in s]
    total = sum(GLYPHS[n].width for n in names)
    k = min(width / total, height / CAP)
    pen, x = SVGPathPen(GLYPHS, ntos=lambda v: f'{v:.1f}'.rstrip('0').rstrip('.')), cx - total * k / 2
    for n in names:
        GLYPHS[n].draw(TransformPen(pen, (k, 0, 0, -k, x, cy + CAP * k / 2)))
        x += GLYPHS[n].width * k
    return f'<path d="{pen.getCommands()}" fill="{fill}"/>'


def squircle(cx, cy, r, n=5.0, steps=180):
    pts = []
    for i in range(steps):
        t = 2 * math.pi * i / steps
        c, s = math.cos(t), math.sin(t)
        pts.append((cx + r * math.copysign(abs(c) ** (2 / n), c), cy + r * math.copysign(abs(s) ** (2 / n), s)))
    return 'M' + 'L'.join(f'{x:.1f} {y:.1f}' for x, y in pts) + 'Z'


# all of it lies within 72..952 both ways, and the icons are cut there: as large as a square lets them be
BOX = '68 68 888 888'
JAR = 'M320 236H704V262C704 300 924 318 924 470V806Q924 952 778 952H246Q100 952 100 806V470C100 318 320 300 320 262Z'


def sprout(cx, base, s, fill):
    """a stem with two leaves"""
    p = lambda x, y: f'{cx + x * s:.1f} {base - y * s:.1f}'
    return (f'<path d="M{p(0, 0)}C{p(0, 30)} {p(2, 40)} {p(0, 62)}" stroke="{fill}" stroke-width="{9 * s:.1f}" stroke-linecap="round" fill="none"/>'
            f'<path d="M{p(0, 56)}C{p(6, 92)} {p(34, 108)} {p(66, 106)}C{p(66, 72)} {p(40, 48)} {p(0, 56)}Z" fill="{fill}"/>'
            f'<path d="M{p(0, 40)}C{p(-4, 70)} {p(-28, 84)} {p(-56, 80)}C{p(-54, 50)} {p(-32, 32)} {p(0, 40)}Z" fill="{fill}"/>')


def pull(x, y, w, tilt, line, fill, edge, head=None):
    """the sign of an archive: a zipper's pull on the jar's neck, caught as it swings"""
    end = w * 2
    tab = (f'M{-w * .3:.1f} 0H{w * .3:.1f}Q{w * .42:.1f} 0 {w * .44:.1f} {w * .14:.1f}L{w * .56:.1f} {end - w * .5:.1f}Q{w * .6:.1f} {end:.1f} {w * .1:.1f} {end:.1f}'
           f'H{-w * .1:.1f}Q{-w * .6:.1f} {end:.1f} {-w * .56:.1f} {end - w * .5:.1f}L{-w * .44:.1f} {w * .14:.1f}Q{-w * .42:.1f} 0 {-w * .3:.1f} 0Z')
    r = w * .19
    hole = f'M{-r:.1f} {end - w * .6:.1f}a{r:.1f} {r:.1f} 0 1 0 {2 * r:.1f} 0V{w * .75:.1f}a{r:.1f} {r:.1f} 0 1 0 {-2 * r:.1f} 0Z'
    top = f'x="{x - w * .6:.1f}" y="{y - w * .42:.1f}" width="{w * 1.2:.1f}" height="{w * .84:.1f}" rx="{w * .24:.1f}"'
    swing = f'transform="translate({x} {y + w * .1:.1f}) rotate({tilt})"'
    return (f'<g fill="{edge}" stroke="{edge}" stroke-width="{line}" stroke-linejoin="round"><path {swing} d="{tab}"/><rect {top}/></g>'
            f'<path {swing} fill="{fill}" fill-rule="evenodd" d="{tab}{hole}"/><rect {top} fill="{head or fill}"/>')


def jar(name, form='large'):
    """form: large (128 and up), medium (24-64, mostly the label), small (up to 20 and lists, no letters)"""
    light, color, dark = COLORS[name]
    lid = f'<rect x="264" y="72" width="496" height="140" rx="50" fill="{dark}"/>'
    collar = f'<path d="M320 190H704V262Q704 282 684 282H340Q320 282 320 262Z" fill="{dark}"/>'
    glass = f'<path d="{JAR}" fill="url(#g)"/>'
    if form == 'small':
        inside = sprout(497, 872, 5.2, '#ffffff')
    elif form == 'medium':
        inside = (collar + pull(414, 246, 132, 32, 34, '#ffffff', dark)
                  + f'<rect x="72" y="446" width="880" height="432" rx="80" fill="{dark}"/>'
                  + text(name.upper(), 512, 662, 780, 296, '#ffffff'))
    else:
        inside = (collar + '<rect x="306" y="104" width="412" height="26" rx="13" fill="#ffffff" fill-opacity=".28"/>'
                  + sprout(662, 630, 2.55, '#ffffff')
                  + f'<rect x="72" y="594" width="880" height="276" rx="56" fill="{dark}"/>'
                  + text(name.upper(), 512, 732, 760, 176, '#ffffff')
                  + pull(412, 252, 132, 34, 36, 'url(#m)', dark, '#ffffff'))
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="{BOX}">
<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{light}"/><stop offset=".62" stop-color="{color}"/><stop offset="1" stop-color="{color}"/></linearGradient>
<linearGradient id="m" x1="0" y1="0" x2="0" y2="1"><stop offset=".3" stop-color="#ffffff"/><stop offset="1" stop-color="#d3dce4"/></linearGradient></defs>
{glass}{lid}{inside}
</svg>'''


def emblem(body, on):
    """the jar in one colour, for the program itself"""
    return (f'<path d="{JAR}" fill="{body}"/><rect x="264" y="72" width="496" height="150" rx="50" fill="{body}"/><rect x="320" y="190" width="384" height="80" fill="{body}"/>'
            + sprout(612, 862, 3.8, on) + pull(412, 246, 136, 32, 32, on, body))


def app(reach=508):
    """reach: half the tile's side. macOS wants a margin (412 of 512) round every program's icon; elsewhere it fills the square."""
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#1fa878"/><stop offset="1" stop-color="#065a42"/></linearGradient></defs>
<path d="{squircle(512, 512, reach)}" fill="url(#g)"/>
<g transform="translate(512 512) scale({reach / 512 * .76:.3f}) translate(-512 -512)">{emblem('#ffffff', '#0b6b4e')}</g>
</svg>'''


def png(svg, size):
    return Image.open(io.BytesIO(cairosvg.svg2png(svg.encode(), output_width=size, output_height=size))).convert('RGBA')


def ico(path, of):
    all = [of(n) for n in (16, 20, 24, 32, 40, 48, 64, 128, 256)]
    all[-1].save(path, sizes=[i.size for i in all], append_images=all[:-1])


def icns(path, of, sizes):
    all = [of(n) for n in sizes]
    all[-1].save(path, append_images=all[:-1])


def fresh(folder):
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    return folder


if __name__ == '__main__':
    OUT.mkdir(parents=True, exist_ok=True)
    (HERE / 'app.svg').write_text(app())
    of = lambda n: png(app(), n)
    of(1024).save(OUT / 'icon.png')
    ico(OUT / 'icon.ico', of)
    icns(OUT / 'icon.icns', lambda n: png(app(412), n), (16, 32, 64, 128, 256, 512, 1024))
    for n in (32, 128, 256):
        of(n).save(OUT / f'{n}x{n}.png')
    (ROOT / 'ui' / 'mark.svg').write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{BOX}">{emblem("currentColor", "var(--surface, #fff)")}</svg>')

    svgs, pack, lists = fresh(HERE / 'pack'), fresh(OUT / 'pack'), fresh(ROOT / 'ui' / 'pack')
    for name in COLORS:
        large, medium, small = (jar(name, f) for f in ('large', 'medium', 'small'))
        of = lambda n: png(small if n <= 20 else medium if n <= 64 else large, n)
        (svgs / f'{name}.svg').write_text(large)
        ico(pack / f'{name}.ico', of)
        if name in OPENS:
            icns(pack / f'{name}.icns', of, (16, 32, 64, 128, 256, 512))
        (lists / f'{name}.svg').write_text(large)
    for family, f in FAMILIES.items():
        (lists / f'_{family}.svg').write_text(jar(f[3].split()[0], 'small'))
    (lists / 'families.json').write_text(json.dumps({e: k for k, f in FAMILIES.items() for e in f[3].split()}))
    for system, kind in (('windows', 'ico'), ('macos', 'icns')):
        # flat, as macOS looks for the icons of documents beside each other in Resources
        (ROOT / 'app' / f'tauri.{system}.conf.json').write_text(json.dumps(
            {'bundle': {'resources': {f'icons/pack/{e}.{kind}': f'pack/{e}.{kind}' if kind == 'ico' else f'{e}.{kind}' for e in OPENS}}}, indent=2) + '\n')

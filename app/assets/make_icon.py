"""Draws the ohpane app icon (logo direction D1, "lifted glass", Paper base)
and writes ohpane.ico, ohpane-icon.o (linked into ohpane.exe) and
ohpane-512.png.

Run from anywhere:  python app/assets/make_icon.py
Geometry is in the 160-unit box of the design canvas's SVG.
"""

import struct
from io import BytesIO
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageOps

HERE = Path(__file__).resolve().parent
SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
SS = 8  # supersampling factor
TOP, BOTTOM = (0xFF, 0xFF, 0xFF), (0xD9, 0xDB, 0xE1)  # Paper gradient


def rrect(draw, box, r, fill, s, width: float = 0, outline=None):
    x, y, w, h = box
    draw.rounded_rectangle(
        [x * s, y * s, (x + w) * s, (y + h) * s], radius=r * s, fill=fill, outline=outline, width=int(width * s)
    )


def render(n: int) -> Image.Image:
    big = n >= 96
    px = n * SS
    s = px / 160

    # Tile: diagonal gradient, top-left white to bottom-right silver.
    # linear_gradient runs top to bottom; turned 45 degrees it runs top-left to
    # bottom-right. Crop away the rotated corners and stretch back to 0..255.
    r = Image.linear_gradient("L").rotate(45, expand=True, resample=Image.Resampling.BICUBIC)
    k = (r.size[0] - 181) // 2
    ramp = ImageOps.autocontrast(r.crop((k, k, k + 181, k + 181))).resize((px, px), Image.Resampling.BICUBIC)
    tile = Image.composite(Image.new("RGBA", (px, px), BOTTOM + (255,)), Image.new("RGBA", (px, px), TOP + (255,)), ramp)
    img = Image.new("RGBA", (px, px), (0, 0, 0, 0))
    mask = Image.new("L", (px, px), 0)
    rrect(ImageDraw.Draw(mask), (0, 0, 160, 160), 36, 255, s)
    img.paste(tile, (0, 0), mask)

    # Soft shadow (blurred) plus a darker core, shifted right with the tilt.
    sh = Image.new("RGBA", (px, px), (0, 0, 0, 0))
    ImageDraw.Draw(sh).ellipse([(86 - 30) * s, (141 - 6) * s, (86 + 30) * s, (141 + 6) * s], fill=(0, 0, 0, int(0.32 * 255)))
    sh = sh.filter(ImageFilter.GaussianBlur(4 * s))
    img = Image.alpha_composite(img, sh)
    core = Image.new("RGBA", (px, px), (0, 0, 0, 0))
    ImageDraw.Draw(core).ellipse([(86 - 15) * s, (141 - 2.6) * s, (86 + 15) * s, (141 + 2.6) * s], fill=(0, 0, 0, int(0.28 * 255)))
    img = Image.alpha_composite(img, core)

    # The phone, drawn upright and then tilted. From the outside in: side
    # buttons, a metal frame (lit from the top left), an even black bezel, the
    # screen, its Dynamic Island and a soft glare from corner to corner.
    # Small sizes keep only the shapes that still read.
    ph = Image.new("RGBA", (px, px), (0, 0, 0, 0))
    d = ImageDraw.Draw(ph)
    if n >= 48:
        btn = (0x2A, 0x2A, 0x30, 255)
        for y0, y1 in ((42, 48), (51, 59), (61, 69)):  # action, volume up, volume down
            rrect(d, (52.4, y0, 3, y1 - y0), 0.8, btn, s)
        rrect(d, (104.6, 50, 3, 14), 0.8, btn, s)  # side button
    body = Image.new("L", (px, px), 0)
    rrect(ImageDraw.Draw(body), (54, 24, 52, 98), 15, 255, s)
    frame = Image.linear_gradient("L").rotate(45, expand=True, resample=Image.Resampling.BICUBIC)
    k = (frame.size[0] - 181) // 2
    frame = ImageOps.autocontrast(frame.crop((k, k, k + 181, k + 181))).resize((px, px), Image.Resampling.BICUBIC)
    metal = Image.composite(Image.new("RGBA", (px, px), (0x18, 0x18, 0x1C, 255)), Image.new("RGBA", (px, px), (0x5C, 0x5C, 0x66, 255)), frame)
    ph.paste(metal, (0, 0), body)
    d = ImageDraw.Draw(ph)
    fw = 1.4 if n >= 48 else 0.0  # frame width; at small sizes the bezel is the whole edge
    rrect(d, (54 + fw, 24 + fw, 52 - 2 * fw, 98 - 2 * fw), 15 - fw, (0x0B, 0x0B, 0x0D, 255), s)

    screen = Image.new("L", (px, px), 0)
    rrect(ImageDraw.Draw(screen), (58.5, 28.5, 43, 89), 11, 255, s)
    shade = Image.linear_gradient("L").resize((px, px))
    glass = Image.composite(Image.new("RGBA", (px, px), (0x14, 0x14, 0x19, 255)), Image.new("RGBA", (px, px), (0x26, 0x26, 0x2F, 255)), shade)
    ph.paste(glass, (0, 0), screen)

    if n >= 48:
        # Glare: a broad band from the bottom-left corner to the top-right
        # one, blurred so it fades in and out, kept inside the screen.
        band = Image.new("L", (px, px), 0)
        ImageDraw.Draw(band).polygon([(p[0] * s, p[1] * s) for p in ((50, 100), (104, 30), (104, 56), (50, 126))], fill=int(0.15 * 255))
        band = band.filter(ImageFilter.GaussianBlur(5 * s))
        band = Image.composite(band, Image.new("L", (px, px), 0), screen)
        ph = Image.alpha_composite(ph, Image.merge("RGBA", (Image.new("L", (px, px), 255),) * 3 + (band,)))
    if n >= 64:
        # Dynamic Island: a floating pill with a gap above it.
        rrect(ImageDraw.Draw(ph), (72, 31.5, 16, 5), 2.5, (0x05, 0x05, 0x06, 255), s)
    # SVG rotate(-10) turns counter-clockwise on screen; so does PIL's positive angle.
    ph = ph.rotate(10, resample=Image.Resampling.BICUBIC, center=(80 * s, 73 * s))
    img = Image.alpha_composite(img, ph)

    # Keep everything inside the tile's rounded corners.
    clip = Image.new("RGBA", (px, px), (0, 0, 0, 0))
    clip.paste(img, (0, 0), mask)
    return clip.resize((n, n), Image.Resampling.LANCZOS)


def png_bytes(im: Image.Image) -> bytes:
    b = BytesIO()
    im.save(b, format="PNG", optimize=True)
    return b.getvalue()


def coff_rsrc_object(resources: list[tuple[int, int, bytes]]) -> bytes:
    """A COFF object holding one .rsrc section, as windres would write it.

    resources: (type id, name id, data). Every entry is US English (0x409).
    GNU ld puts the section into the exe's resource directory; each data
    entry's address gets an IMAGE_REL_AMD64_ADDR32NB relocation.
    """
    types: dict[int, list[tuple[int, bytes]]] = {}
    for t, n, d in resources:
        types.setdefault(t, []).append((n, d))
    type_ids = sorted(types)

    def directory(count: int) -> int:
        return 16 + 8 * count

    # Layout: root dir, then one name dir per type, then one language dir per
    # resource, then the data entries, then the data.
    root_size = directory(len(type_ids))
    name_dirs, off = {}, root_size
    for t in type_ids:
        name_dirs[t] = off
        off += directory(len(types[t]))
    lang_dirs, entries = {}, {}
    for t in type_ids:
        for n, _ in sorted(types[t]):
            lang_dirs[(t, n)] = off
            off += directory(1)
    for t in type_ids:
        for n, _ in sorted(types[t]):
            entries[(t, n)] = off
            off += 16
    data_offs = {}
    for t in type_ids:
        for n, d in sorted(types[t]):
            off += -off % 8
            data_offs[(t, n)] = off
            off += len(d)
    sec = bytearray(off + (-off % 4))

    def put_dir(at: int, items: list[tuple[int, int, bool]]) -> None:
        struct.pack_into("<IIHHHH", sec, at, 0, 0, 0, 0, 0, len(items))
        for i, (ident, target, is_dir) in enumerate(items):
            struct.pack_into("<II", sec, at + 16 + 8 * i, ident, target | (0x80000000 if is_dir else 0))

    put_dir(0, [(t, name_dirs[t], True) for t in type_ids])
    relocs = []
    for t in type_ids:
        put_dir(name_dirs[t], [(n, lang_dirs[(t, n)], True) for n, _ in sorted(types[t])])
        for n, d in sorted(types[t]):
            put_dir(lang_dirs[(t, n)], [(0x409, entries[(t, n)], False)])
            struct.pack_into("<IIII", sec, entries[(t, n)], data_offs[(t, n)], len(d), 0, 0)
            relocs.append(entries[(t, n)])
            sec[data_offs[(t, n)] : data_offs[(t, n)] + len(d)] = d

    header_size, section_header_size = 20, 40
    raw_ptr = header_size + section_header_size
    reloc_ptr = raw_ptr + len(sec)
    sym_ptr = reloc_ptr + 10 * len(relocs)
    out = struct.pack("<HHIIIHH", 0x8664, 1, 0, sym_ptr, 1, 0, 0)
    out += struct.pack("<8sIIIIIIHHI", b".rsrc", 0, 0, len(sec), raw_ptr, reloc_ptr, 0, len(relocs), 0, 0x40300040)
    out += bytes(sec)
    for r in relocs:
        out += struct.pack("<IIH", r, 0, 3)  # IMAGE_REL_AMD64_ADDR32NB against symbol 0
    out += struct.pack("<8sIhHBB", b".rsrc", 0, 1, 0, 3, 0)  # section symbol, static
    out += struct.pack("<I", 4)  # empty string table
    return out


def main() -> None:
    images = [(n, png_bytes(render(n))) for n in SIZES]

    # .ico: directory + PNG images (Windows Vista and later read PNG entries).
    ico = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for n, data in images:
        ico += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    ico += b"".join(d for _, d in images)
    (HERE / "ohpane.ico").write_bytes(ico)

    # Icon group (RT_GROUP_ICON): one entry per size, pointing at RT_ICON ids 1..n.
    group = struct.pack("<HHH", 0, 1, len(images))
    for i, (n, data) in enumerate(images, start=1):
        group += struct.pack("<BBBBHHIH", n % 256, n % 256, 0, 0, 1, 32, len(data), i)

    # The same resources as a COFF object for GNU ld (no windres needed).
    resources = [(3, i, data) for i, (_, data) in enumerate(images, start=1)] + [(14, 1, group)]
    (HERE / "ohpane-icon.o").write_bytes(coff_rsrc_object(resources))

    render(512).save(HERE / "ohpane-512.png")
    print("wrote ohpane.ico, ohpane-icon.o, ohpane-512.png:", ", ".join(f"{n}px" for n, _ in images))


if __name__ == "__main__":
    main()

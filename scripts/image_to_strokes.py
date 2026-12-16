"""Turn a picture into a stroke script for the Freefall client (`--script`).

The picture (a file, or whatever is on the clipboard: copy it in Word or the
browser first) is fitted into the box of the Paint canvas, sampled on a grid,
and each sample is matched to the nearest Paint colour. Each horizontal run
of one colour becomes one pencil drag. The result is a rough trace: flat
colour areas, not an exact copy.

Usage:
    python scripts/image_to_strokes.py --clipboard --box 2462 395 864 1537 --out dog.txt
    python scripts/image_to_strokes.py picture.png --box 2462 395 864 1537 --out dog.txt

The palette and pencil coordinates are screen pixels for the Paint window at
the default zoom. Check them on your screen before a real run.
"""

import argparse
import sys
from pathlib import Path

from PIL import Image, ImageGrab

# Paint's colour palette: (red, green, blue) -> screen point to click.
# Row 1 is y=137, row 2 is y=173, columns are 3115 to 3440 in steps of ~36.
PALETTE = {
    (0, 0, 0): (3115, 137),
    (127, 127, 127): (3153, 137),
    (128, 0, 0): (3189, 137),
    (237, 28, 36): (3225, 137),
    (255, 127, 39): (3260, 137),
    (255, 242, 0): (3296, 137),
    (34, 177, 76): (3332, 137),
    (0, 162, 232): (3368, 137),
    (63, 72, 204): (3404, 137),
    (163, 73, 164): (3440, 137),
    (255, 255, 255): (3115, 173),
    (195, 195, 195): (3153, 173),
    (185, 122, 87): (3189, 173),
    (255, 174, 201): (3225, 173),
    (255, 201, 14): (3260, 173),
    (181, 230, 29): (3296, 173),
    (153, 217, 234): (3332, 173),
    (112, 146, 190): (3368, 173),
    (200, 191, 231): (3404, 173),
}
PENCIL = (2314, 143)  # the pencil tool in Paint's toolbar


def nearest(rgb):
    return min(PALETTE, key=lambda c: sum((a - b) ** 2 for a, b in zip(c, rgb)))


def runs_for(grid, colour, w, h, step):
    """Horizontal runs of `colour` on the sampled grid, as (row, x_start, x_end)."""
    out = []
    for r in range(h):
        start = None
        for c in range(w + 1):
            on = c < w and grid[r][c] == colour
            if on and start is None:
                start = c
            elif not on and start is not None:
                if c - start >= 1:
                    out.append((r, start, c - 1))
                start = None
    return out


def build(img, box, max_strokes, min_step):
    x0, y0, bw, bh = box
    img = img.convert("RGB")
    step = min_step
    while True:
        w, h = max(1, bw // step), max(1, bh // step)
        small = img.resize((w, h), Image.Resampling.BILINEAR)
        grid = [[nearest(small.getpixel((c, r))) for c in range(w)] for r in range(h)]
        runs = {col: runs_for(grid, col, w, h, step) for col in set(sum(grid, []))}
        total = sum(len(v) for v in runs.values())
        if total <= max_strokes or step >= 60:
            break
        step += 2  # coarser grid until the stroke count fits
    lines = ["key Escape", "wait 0.3", f"click {PENCIL[0]} {PENCIL[1]}", "wait 0.25"]
    # Most common colour first (usually the background), so details paint over it.
    counts = {col: sum(1 for row in grid for c in row if c == col) for col in runs}
    for col in sorted(runs, key=lambda c: -counts[c]):
        rs = runs[col]
        if not rs:
            continue
        px, py = PALETTE[col]
        lines += [f"click {px} {py}", "wait 0.25"]
        for r, a, b in rs:
            y = y0 + r * step + step // 2
            lines.append(f"drag {x0 + a * step} {y} {x0 + b * step + step // 2} {y}")
            lines.append("wait 0.1")
    return lines, step, total


def main(argv):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("picture", nargs="?", help="image file (omit with --clipboard)")
    p.add_argument("--clipboard", action="store_true", help="use the image on the clipboard")
    p.add_argument("--box", nargs=4, type=int, required=True, metavar=("X", "Y", "W", "H"),
                   help="the canvas rectangle on screen, in pixels")
    p.add_argument("--max-strokes", type=int, default=400, help="upper limit on drags")
    p.add_argument("--step", type=int, default=12, help="starting grid size in pixels")
    p.add_argument("--out", required=True, help="stroke file to write")
    a = p.parse_args(argv)
    if a.clipboard:
        img = ImageGrab.grabclipboard()
        if not isinstance(img, Image.Image):
            sys.exit("the clipboard has no image: copy a picture first")
    elif a.picture:
        img = Image.open(Path(a.picture))
    else:
        sys.exit("give a picture file or --clipboard")
    lines, step, total = build(img, tuple(a.box), a.max_strokes, a.step)
    Path(a.out).write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"wrote {a.out}: {total} strokes on a {step}px grid")


if __name__ == "__main__":
    main(sys.argv[1:])

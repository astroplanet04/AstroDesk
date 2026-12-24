"""Disegna l'icona di AstroDesk (serve Pillow): python scripts/make-icon.py"""
from pathlib import Path
from PIL import Image, ImageDraw

S = 1024
AMBER, INK, LIGHT = (255, 178, 36, 255), (20, 23, 24, 255), (236, 239, 238, 255)
out = Path(__file__).parent.parent / "crates/app/assets"


def ring(front):
    # Metà anello davanti al pianeta e metà dietro
    layer = Image.new("RGBA", (S, S))
    d = ImageDraw.Draw(layer)
    d.arc((96, 372, 928, 652), 0 if front else 180, 180 if front else 360, LIGHT, 60)
    return layer.rotate(24, Image.BICUBIC)


img = Image.new("RGBA", (S, S))
ImageDraw.Draw(img).rounded_rectangle((0, 0, S - 1, S - 1), 230, INK)
img.alpha_composite(ring(False))
ImageDraw.Draw(img).ellipse((262, 262, 762, 762), AMBER)
img.alpha_composite(ring(True))
out.mkdir(parents=True, exist_ok=True)
img.resize((256, 256), Image.LANCZOS).save(out / "icon.png")
img.resize((256, 256), Image.LANCZOS).save(
    out / "icon.ico", sizes=[(n, n) for n in (16, 24, 32, 48, 64, 128, 256)])

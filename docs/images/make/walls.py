"""Wallpapers of our own for the pictures: soft folds of light. walls.py <folder>"""
import sys
import numpy as np
from PIL import Image

def rgb(h): return np.array([int(h[i:i + 2], 16) for i in (0, 2, 4)], float) / 255
def smooth(t): t = np.clip(t, 0, 1); return t * t * (3 - 2 * t)

def wall(w, h, colors, seed):
    r = np.random.default_rng(seed)
    y, x = np.mgrid[0:h, 0:w]; u = x / w; v = y / h
    c = [rgb(k) for k in colors]
    t = smooth(v * .8 + u * .35)[..., None]
    im = c[0] * (1 - t) + c[1] * t
    folds = 5
    for i in range(folds):
        a, b = r.uniform(.05, .11), r.uniform(.02, .05)
        p, q = r.uniform(0, 6.28, 2)
        edge = .30 + i * .155 + a * np.sin(u * 3.4 + p) + b * np.sin(u * 7.1 + q) - .16 * (u - .5)
        d = v - edge
        # what lies below throws a soft shadow up, and catches light along its rim
        im *= (1 - .30 * np.exp(-np.clip(-d, 0, 9) / .045) * (d < 0))[..., None]
        s = smooth(d / .34)[..., None]
        k = c[1 + i % (len(c) - 1)]; n = c[1 + (i + 1) % (len(c) - 1)]
        body = np.clip(k * 1.12 + .05, 0, 1) * (1 - s) + (n * .55 + c[0] * .30) * s
        body = np.clip(body + (.16 * np.exp(-np.clip(d, 0, 9) / .012))[..., None], 0, 1)
        m = np.clip(d * h / 1.5 + .5, 0, 1)[..., None]
        im = im * (1 - m) + body * m
    im += (r.random((h, w, 1)) - .5) / 128  # no bands in the gradients
    return Image.fromarray((np.clip(im, 0, 1) * 255).astype('uint8'))

if __name__ == '__main__':
    out = sys.argv[1]
    for name, size, colors, seed in (
        ('hero', (2880, 1800), ('0b1436', '1f4fd8', '7a4be0', 'f0668a', 'ff9e5e'), 7),
        ('controls', (2240, 1480), ('101a4a', '2a5be8', '6a48dc', 'c054d8'), 3),
        ('wireless', (2240, 1480), ('06283d', '0f7fb8', '18a5a0', '3a6be0'), 11),
        ('notices', (2240, 1480), ('2a0f3f', '8e3bc4', 'e2557e', 'ff8f5a'), 5),
        ('sound', (2240, 1480), ('3a1022', 'c8415a', 'f0803c', 'b03a94'), 9),
        ('languages', (2240, 1200), ('06302c', '118a72', '2aa7a0', '2f6fd0'), 17),
        ('preview', (2240, 1480), ('0a1f44', '2f7de0', '4fb6e8', '8a6cf0'), 23),
        ('menu', (2240, 1480), ('1b1240', '5a3fd0', 'a04fd8', 'f07aa0'), 29),
        ('tray', (2240, 920), ('0c2233', '1f6f9e', '3fb0a8', '5a7be8'), 31),
        ('dock', (2000, 480), ('0b1436', '1f4fd8', '7a4be0', 'f0668a'), 21)):
        wall(*size, colors, seed).save(f'{out}/wall-{name}.png')

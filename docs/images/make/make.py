"""Makes the pictures in docs/images. Needs Pillow, numpy and Edge, and a screen at 200 %:

    python docs/images/make/make.py

Everything is drawn by Glasspier's own code (src/shots.rs) with made-up data: nothing of the screen
or of this computer's networks, devices and notifications gets into the pictures.
"""
import os, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from PIL import Image

here = Path(__file__).resolve().parent
out, root = here.parent, here.parents[2]
edge = r'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'

def shoot(tmp, pic, lang, w, h, width):
    png = tmp / f'out-{pic}-{lang}.png'
    url = f'{(here / "card.html").as_uri()}?dir={tmp.as_uri()}&pic={pic}&lang={lang}'
    subprocess.run([edge, '--headless=new', '--disable-gpu', '--hide-scrollbars', '--no-first-run', '--allow-file-access-from-files',
                    f'--user-data-dir={tmp / ("edge-" + pic + lang)}', '--force-device-scale-factor=2', f'--window-size={w},{h}',
                    '--virtual-time-budget=8000', f'--screenshot={png}', url], check=True, capture_output=True, timeout=60)
    im = Image.open(png).convert('RGB').crop((0, 0, w * 2, h * 2))
    im = im.resize((width, round(h * width / w)), Image.LANCZOS)
    name = pic if lang == 'en' else f'{pic}-{lang}'
    if pic == 'social':
        im.save(out / 'social-preview.png', optimize=True)
    else:
        im.save(out / f'{name}.jpg', quality=90, subsampling=0, progressive=True, optimize=True)

def dock(tmp):
    """The mouse moving along the Dock."""
    wall = Image.open(tmp / 'wall-dock.png').convert('RGBA')
    frames = []
    for f in sorted(tmp.glob('dock-[0-9]*.png')):
        d, im = Image.open(f).convert('RGBA'), wall.copy()
        # (it is wider than the picture: nothing is at its ends)
        over = max(0, d.width - im.width)
        d = d.crop((over // 2, 0, d.width - (over - over // 2), d.height))
        im.alpha_composite(d, ((im.width - d.width) // 2, im.height - d.height - 40))
        frames.append(im.convert('RGB').resize((1400, 336), Image.LANCZOS))
    times = [40] * len(frames)
    times[-1] = 900
    frames[0].save(out / 'dock.webp', save_all=True, append_images=frames[1:], duration=times, loop=0, quality=82, method=4)

def main(tmp):
    subprocess.run([sys.executable, here / 'walls.py', tmp], check=True)
    subprocess.run(['cargo', 'test', '--release', '--bin', 'glasspier', 'shots::parts', '--', '--ignored'], cwd=root, check=True, env={**os.environ, 'GLASSPIER_SHOTS': str(tmp)})
    compose(tmp)

def compose(tmp, only=()):
    jobs = [('social', 'en', 1280, 640, 1280)]
    for lang in ('en', 'vi'):
        jobs += [('hero', lang, 1440, 900, 2400)] + [(p, lang, 1120, 740, 2000) for p in ('preview', 'menu', 'controls', 'notices', 'wireless', 'sound')] + [('tray', lang, 1120, 460, 2000), ('languages', lang, 1120, 600, 2000)]
    with ThreadPoolExecutor(4) as pool:
        all_ = [pool.submit(shoot, tmp, *j) for j in jobs if not only or j[0] in only]
        if not only or 'dock' in only:
            all_.append(pool.submit(dock, tmp))
        for f in all_:
            f.result()

if __name__ == '__main__':
    if len(sys.argv) > 1:  # the folder where the parts are already; pictures to renew
        compose(Path(sys.argv[1]).resolve(), sys.argv[2:])
    else:
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as t:
            main(Path(t).resolve())

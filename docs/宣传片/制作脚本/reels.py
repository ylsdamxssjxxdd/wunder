"""One shared clock for the hull, camera, effects and typography."""
from bisect import bisect_right
from functools import lru_cache

import canvas as c
from take import shot
from words import captions, labels

FORMATS = {'短版本': (55, 1080, 1920), '长版本': (180, 1920, 1080)}
ACCENTS = {'短版本': [(17.7,.74),(26,.49),(36.7,.54),(46,.94)],
           '长版本': [(30,.34),(62.6,.86),(85.3,.75),(102.2,.38),
                    (124,.65),(144,.55),(170,.97)]}

@lru_cache(maxsize=2)
def script(name):
    return captions(FORMATS[name][0], name=name)


def text(value, y, size, ink, font, gap, opacity, max_fraction=.88):
    texture = c.text(value, font, size, gap, 0)
    scale = min(1., c.VIEW_WIDTH*max_fraction/texture.w)
    return c.ty(value, 960., y, size, ink, font, gap, opacity,
                sc=scale, sq=1920./c.VIEW_WIDTH)


def render(t, name):
    seconds, width, height = FORMATS[name]
    portrait = width < height
    c.start(t, c.WH)
    dark = shot(t, seconds)
    ink = c.WH if dark else (.075,.067,.111)
    cues, starts = script(name)
    idx = bisect_right(starts, t)-1
    stamp, title, sub = cues[idx]
    opacity = c.ez((t-stamp+.02)/.34)*c.ez((starts[idx+1]-t+.015)/.27)
    if title:
        text('wunder', 142 if portrait else 112, 79 if portrait else 144,
             ink, 'e', -2, opacity)
        text(labels['片尾定位'], 226 if portrait else 207, 23 if portrait else 39,
             ink, 'n', 3, opacity, .83)
    if sub:
        if (name == '短版本' and 16.2 <= t <= 18.35) or (name == '长版本' and 61.0 <= t <= 65.6):
            ink = c.WH
        rows = sub.split('\\n')
        step = 37 if portrait else 59
        y = (705 if portrait else 746) - step*(len(rows)-1)*.5
        for i, row in enumerate(rows):
            text(row, y+i*step, 28 if portrait else 43, ink, 'n', 1, opacity)
    end_alpha = c.ez((t-(seconds-(5.2 if portrait else 7.3)))/1.23)
    if end_alpha > 0.:
        white = (1.,.94,.91)
        text('wunder', 209 if portrait else 160, 83 if portrait else 162, white, 'e', -2, end_alpha)
        text(labels['片尾中文名'], 298 if portrait else 284, 40 if portrait else 57,
             white, 's', 9, end_alpha)
        text(labels['片尾定位'], 639 if portrait else 675, 24 if portrait else 34,
             white, 'n', 2, end_alpha)
        text(labels['片尾网址'], 692 if portrait else 731, 12 if portrait else 20,
             white, 'm', 0, end_alpha)
    return c.finish()

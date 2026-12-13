"""Frame the hull in the actual aspect ratio, with space for subtitles."""
from functools import lru_cache
import numpy as np
import canvas as c


@lru_cache(maxsize=1)
def hull_points():
    vertices = np.fromfile('verts', dtype='f').reshape(-1, 7)[:, :3]
    limits = np.r_[vertices.argmin(axis=0), vertices.argmax(axis=0)]
    return np.concatenate((vertices[::127], vertices[limits]))


def compose(camera, attitude):
    portrait = c.W < c.H
    look = c.unit(camera[3:6]-camera[:3])
    side = c.unit(np.cross(look, [0., 1., 0.]))
    up = np.cross(look, side)
    roll = np.deg2rad(camera[7])
    right = np.cos(roll)*side+np.sin(roll)*up
    down = -np.cos(roll)*up+np.sin(roll)*side
    vertices = hull_points() @ attitude.T - camera[:3]
    depth = np.maximum(12., vertices @ look)
    focal = camera[6]
    x = vertices @ right * focal / depth
    y = vertices @ down * focal / depth
    x_limit = c.VIEW_WIDTH * (.402 if portrait else .453)
    # Smoothly blend active framing limits when the projected hull rolls.
    scale = (1. + (np.max(abs(x))/x_limit)**10 + (np.max(abs(y))/262.)**10)**(-.1)
    camera[6] *= scale

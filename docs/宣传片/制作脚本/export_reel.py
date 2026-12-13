"""Render one brand edit as H.264/AAC or inspect a source frame."""
import os
from pathlib import Path
import subprocess
import sys


name = sys.argv[1]
size = {'短版本': '1080x1920', '长版本': '1920x1080'}[name]
os.environ['WUNDER_SIZE'] = size

from PIL import Image
from reels import ACCENTS, FORMATS, render
from music import score


seconds = FORMATS[name][0]
if len(sys.argv) > 2:
    time = float(sys.argv[2])
    if not 0 <= time < seconds:
        raise SystemExit('时刻超出影片时长。')
    Image.fromarray(render(time, name)).save('frame.png')
    raise SystemExit(0)

SCORES = {
    '短版本': [(0,0,.025,.03),(4,1,.07,.07),(8,3,.10,.12),(12,4,.14,.20),
             (17.6,5,.43,.71),(22,6,.49,.68),(27,7,.47,.61),(33,8,.35,.42),
             (38,4,.30,.43),(42,6,.47,.60),(46,5,.64,1.),(51,5,.26,.20),(55,0,0,0)],
    '长版本': [(0,0,.025,.03),(7,1,.07,.06),(14,3,.10,.15),(21,4,.15,.19),
             (30,2,.19,.30),(37,3,.15,.23),(44,0,.13,.18),(52,1,.19,.29),
             (58,4,.31,.42),(62.6,5,.52,.76),(69,6,.68,.84),(76,7,.58,.78),
             (85.3,5,.72,.95),(92,6,.44,.57),(100,7,.47,.65),(107,8,.35,.49),
             (113,0,.25,.37),(120,3,.38,.53),(124,4,.41,.57),(132,6,.55,.73),
             (138,8,.37,.48),(144,5,.52,.66),(152,6,.47,.61),(161,4,.49,.63),
             (170,5,.72,1.),(174,5,.28,.21),(180,0,0,0)],
}
score(seconds, SCORES[name], ACCENTS[name])
credit = ('AAA Wunder (Remake!!) by Moon ji woo https://sketchfab.com/3d-models/'
          'aaa-wunder-remake-ea08cb9c7e9a4dbeb7cd07449159b1c7 | CC BY 4.0 '
          'https://creativecommons.org/licenses/by/4.0/ | Adapted model, lighting and animation.')
partial = Path('.picture.partial.mp4')
mobile = name == '短版本'
# Spend bits on moving details; cap peaks over a two-second VBV window.
peak_kbps = 3600 if mobile else 3200
command = ['ffmpeg', '-nostdin', '-v', 'error', '-y', '-f', 'rawvideo', '-pix_fmt', 'rgba',
           '-s', size, '-r', '30', '-i', '-', '-i', f'mix{seconds}.wav',
           '-vf', 'scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,setsar=1',
           '-c:v', 'libx264', '-preset', 'slow', '-crf', '24', '-g', '30' if mobile else '60',
           '-profile:v', 'baseline' if mobile else 'high', '-level:v', '4.0', '-threads', '10',
           '-maxrate:v', f'{peak_kbps}k', '-bufsize:v', f'{2*peak_kbps}k',
           '-colorspace', 'bt709', '-color_primaries', 'bt709', '-color_trc', 'bt709',
           '-c:a', 'aac', '-profile:a', 'aac_low', '-b:a', '160k', '-ar', '48000', '-ac', '2', '-movflags', '+faststart', '-metadata', 'comment='+credit,
           str(partial)]
if mobile:
    command[-1:-1] = ['-bf', '0', '-refs', '1', '-tag:v', 'avc1',
                      '-brand', 'mp42', '-video_track_timescale', '30000']
with subprocess.Popen(command, stdin=subprocess.PIPE) as process:
    print(f'{name} · {size} · {seconds*30} 帧', flush=True)
    for frame in range(seconds*30):
        process.stdin.write(memoryview(render(frame/30, name)).cast('B'))
        if (frame+1)%600==0:
            print(f'{frame+1}/{seconds*30}', flush=True)
    process.stdin.close()
    if process.wait() != 0:
        raise RuntimeError('FFmpeg 导出失败')
partial.replace(f'{name}.mp4')

"""Parse the editable Chinese text independently of shot selection."""
from pathlib import Path
import os
root=Path(os.environ.get('WUNDER_COPY','配文'))
def lines(name):
 p=root/(name+'.txt')
 for no,s in enumerate(p.read_text(encoding='utf-8-sig').splitlines(),1):
  if s.strip() and not s.lstrip().startswith('#'):
   yield f'{p}:{no}',s.strip()

def captions(L, name=None):
 ret=[]
 for src,s in lines(name or f'{L//60}分钟'):
  parts=s.split('|',2)
  if len(parts)!=3:raise ValueError(src+' 需要两条竖线')
  start,title,sub=(v.strip() for v in parts);m,sec=start.split(':');stamp=int(m)*60+float(sec)
  if not 0<=float(sec)<60 or not 0<=stamp<L or ret and stamp<=ret[-1][0]:raise ValueError(src+' 时间不在有效范围或次序错误')
  ret.append((stamp,title,sub))
 if not ret or ret[0][0]!=0:raise ValueError('首条时间必须为 00:00')
 return ret,[r[0] for r in ret]+[L]
labels={}
for src,line in lines('共用字卡'):
 k,sep,v=line.partition('=')
 if not sep:raise ValueError(src+' 缺少等号')
 labels[k.strip()]=v.strip()

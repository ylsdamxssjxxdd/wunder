import numpy as np, ctypes as C, glob,os,sys,cv2,time,subprocess
from math import *
from PIL import Image,ImageFont,ImageDraw,ImageFilter
from functools import lru_cache
cv2.setNumThreads(1)
W,H=map(int,os.environ.get("WUNDER_SIZE","2560x1088").split("x"))
VIEW_WIDTH=816.*W/H
G=C.CDLL('./render.so');G.init(W,H);ff=C.c_float; pt=lambda m:C.c_void_p(m.ctypes.data)
def vec(n,*s):return (ff*n)(*s)
arr=np.zeros((H,W,4),np.uint8)
R=(1.,.155,.045);O=(1.,.42,.095);K=(.028,.032,.064);B=(.055,.14,.245);A=(.24,.84,1.);WH=(1.,1.,1.);GOLD=(1.,.808,.48)
def clamp(x):return max(0,min(1,x))
def ez(x):x=clamp(x);return x*x*(3-2*x)
def mix(a,b,t):return a+t*(b-a)
def unit(v):return v/np.linalg.norm(v)
def start(t,col=K):
 global T,fx
 T=t;fx=[.24,.35,0,0,0,.92,0,1];G.start(*map(ff,[t,*col]))
def finish():G.finish(pt(arr),vec(8,*fx));return arr
def project(pts):
 P,mat=cam;k=(np.array(pts)-P)@mat;return (k[...,:2]/np.maximum(.01,k[...,2:]))*[1920./VIEW_WIDTH,1.]+[960,408],k[...,2]
def save(p):cv2.imwrite(p,cv2.cvtColor(finish(),cv2.COLOR_RGBA2BGR),[1,95])
class Tex:
 def __init__(self,data):
  im=np.ascontiguousarray(data,dtype=np.uint8);self.h,self.w=im.shape[:2];self.id=G.texture(self.w,self.h,pt(im))
 def __del__(self):
  if G:G.release(self.id)
def im(s,x=960,y=408,w=None,h=None,op=1,col=WH,ang=0,yaw=0,tilt=0,mode=1,style=0,val=0,uv=(0,0,1,1)):
 if op<=0:return
 if isinstance(s,(str,int)):s=pic(s)
 if w==None:w=s.w
 if h==None:h=w*s.h/s.w
 G.sprite(s.id,vec(20,x,y,w,h,radians(ang),yaw,tilt,min(1,op),*col,1,style,val,0,0,*uv),mode)
def box(x,y,w,h,c=WH,o=1,a=0,**kw):im('block',x,y,w,h,o,c,a,**kw)
def bar(x1,y1,x2,y2,width=1,c=WH,o=1):box((x1+x2)/2,(y1+y2)/2,hypot(y2-y1,x2-x1),width,c,o,degrees(atan2(y2-y1,x2-x1)))
def graph(n,x=960,y=408,s=1,t=None,col=WH,o=1,e=1,j=0,k=0,b=1):
 if t==None:t=T
 if o>0:G.graph(vec(16,n,x,y,s,t,e,j,k,*col,o),b)
def glow(x,y,s=1,col=A,o=1,asp=1):
 if o>0 and s>.001:graph(4,x,y,s,col=col,o=o,e=asp,b=2)
def line(geo,points=0,add=1):
 m=np.ascontiguousarray(geo,dtype='f4').reshape(-1,8);G.lines(len(m),pt(m),add+1,points)
@lru_cache(None)
def font(ft,sz):
 f={'s':'SerifCJK-Bold.ttc','r':'SerifCJK-Regular.ttc','b':'SansCJK-Black.ttc','n':'SansCJK-Medium.ttc','l':'SansCJK-Light.ttc'}
 if ft in f:return ImageFont.truetype('/usr/share/fonts/opentype/noto/Noto'+f[ft],sz,index=2)
 return ImageFont.truetype({'m':'/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf','i':'/usr/share/fonts/truetype/liberation/LiberationSerif-Italic.ttf','e':'/usr/share/fonts/truetype/liberation/LiberationSerif-Bold.ttf'}[ft],sz)
@lru_cache(530)
def text(s,ft,sz,gap,soft):
 F=font(ft,sz);ext=F.getbbox(s);b=5+soft*2;z=Image.new('RGBA',(round(ext[2]-ext[0]+b*2+gap*(len(s)-1)),ext[3]-ext[1]+b*2),(255,255,255,0));d=ImageDraw.Draw(z);xy=(b-ext[0],b-ext[1]);
 if gap:
  x=xy[0]
  for c in s:d.text((x,xy[1]),c,font=F,fill='white');x+=F.getlength(c)+gap
 else:d.text(xy,s,font=F,fill='white')
 if soft:z=z.filter(ImageFilter.GaussianBlur(soft))
 return Tex(z)
def ty(s,x=960,y=408,z=56,c=WH,ft='s',g=0,op=1,an=0,sc=1,sq=1,soft=0,reveal=1,**kw):
 if op<=.001:return
 a=text(s,ft,z,g,soft);w=a.w*sc*sq;h=a.h*sc
 if reveal<1:kw.update(style=4,val=reveal)
 im(a,x+w*an*.5,y,w,h,op,c,**kw);return w
@lru_cache(None)
def pic(n):
 if n=='block':return Tex(np.full((2,2,4),255,np.uint8))
 if n=='pilot':
  data=np.array(Image.open('art/ayanami.png').convert('RGBA'));R=data[:,:,0].copy();m=np.where(R<205,255,0).astype('uint8');m=cv2.morphologyEx(m,cv2.MORPH_CLOSE,np.ones((3,3),np.uint8));cnt=cv2.findContours(m,cv2.RETR_EXTERNAL,cv2.CHAIN_APPROX_SIMPLE)[0];ma=np.zeros_like(m);cv2.drawContours(ma,[c for c in cnt if cv2.contourArea(c)>62],-1,255,-1);ma=cv2.dilate(ma,np.ones((3,3),np.uint8));data[:,:,3]=cv2.GaussianBlur(ma,(5,5),.95);return Tex(data)
 if type(n)==int:path='art/ref%d.png'%n
 elif n in ('ayanami','Scrolls','eva01-head','wunder','wunder-like'):path='art/'+n+'.png'
 elif n.endswith('.jpg') or n.startswith('../../'):path=n
 else:path='art/wunder-'+n+'.png'
 i=Image.open(path).convert('RGBA');return Tex(i)
def dust(n=400,sp=1,col=WH,alp=.5,w=14,dx=0,add=1):
 u=rand[:n];q=1+u[:,0]**4*6;v=np.empty((n,8),np.float32);v[:,0]=(u[:,1]*2000+(np.cos(T*sp*.49+u[:,0]*11)*11+dx*sp*T)*q)%2020-50;v[:,1]=(u[:,2]*940-T*q*sp*16)%940-62;v[:,2]=w*q;v[:,4:7]=col;v[:,7]=alp*(.55+.45*np.cos(T*1.2+u[:,2]*30));line(v,1,add)
rand=np.random.RandomState(890).uniform(size=(6000,6)).astype('f')
def rune(x,y,s,t,co=GOLD,op=1):
 a=np.arange(64)*pi/32+t*.08;b=np.arange(6);ind=((np.arange(64)[:,None]>>b)&1).ravel();u=np.stack((np.sin(a),-np.cos(a)),1).repeat(6,axis=0);v=np.stack((-u[:,1],u[:,0]),1);center=[x,y]+u*(262+np.tile(b,64)[:,None]*8)*s
 # six broken or whole lines, moving as a single dial
 d=np.stack([center+v*dx[:,None]*s+u*e*s for dx,e in [(ind*0-9.5,-1),(ind*0-9.5,1),(ind*0+9.5,-1),(ind*0+9.5,1)]],axis=1)
 V=np.ones((len(u),3,2,2,8),'f');V[:,:,:,:,:2]=(center[:,None,None,None,:]+v[:,None,None,None,:]*np.stack((ind*0-9.5,ind*7.-5,ind*-7.+5,ind*0+9.5),1).reshape(-1,1,2,2,1)*s+u[:,None,None,None,:]*np.array([-1,0,1]).reshape(1,3,1,1,1)*s);V[:,:,:,:,4:7]=co;V[:,:,:,:,7]=op*.74;line(V);graph(2,x,y,s*1.19,-t*.67,col=co,o=op*.72,b=2)

import numpy as np
from math import *
from functools import lru_cache
A=np.array;Y=A([0,1,0]);X=A([1,0,0]);Z=A([0,0,1]);I=np.eye(3)
def unit(v):return v/np.maximum(1.e-10,np.linalg.norm(v,axis=-1,keepdims=True))
def rot(a,b):
 k=np.eye(3)[a];c,s=cos(b),sin(b);return c*I+(1-c)*np.outer(k,k)+np.cross(k,I).T*s
def RX(a):return rot(0,a)
def RY(a):return rot(1,a)
def RZ(a):return rot(2,a)
def hexcol(s):return A(list(bytes.fromhex(s)))/255.
navy,ink,metal,rust,pale,white,cyan,gold,red,grey,blue,orange=map(hexcol,'253353 101529 48597A C42822 B1C4DC EBF3FF 15E6FD EFA034 F93219 778AA6 0F79D9 FA6023'.split())
class Mesh:
 def __init__(self):self.parts=[];self.j=0;self.H=np.eye(3);self.P=np.zeros(3);self.ao=1
 def put(self,p,n,idx,c,l=0):
  p=np.array(p).reshape(-1,3)@self.H.T+self.P;n=np.array(n).reshape(-1,3)@self.H.T;v=np.empty((len(p),12),'f');v[:,:3]=p;v[:,3:6]=n;v[:,6:9]=c;v[:,9:]=[l,self.j,self.ao];self.parts.append((v,np.array(idx,'i').reshape(-1,3)))
 def get(self):
  V=[];F=[];k=0
  for v,f in self.parts:V.append(v);F.append(f+k);k+=len(v)
  return np.concatenate(V),np.concatenate(F).astype('I')
 def flat(self,p,c,l=0):
  p=np.array(p);n=unit(np.cross(p[1]-p[0],p[2]-p[0]));self.put(p,n,[(0,i,i+1) for i in range(1,len(p)-1)],c,l)
 def surf(self,P,c,l=0,closed=True,smooth=True,loop=False):
  P=np.array(P);r,k=P.shape[:2];f=topo(r,k,closed,loop)
  if smooth:
   U=np.roll(P,-1,0)-np.roll(P,1,0);V=np.roll(P,-1,1)-np.roll(P,1,1)
   if not loop:U[0]=P[1]-P[0];U[-1]=P[-1]-P[-2]
   if not closed:V[:,0]=P[:,1]-P[:,0];V[:,-1]=P[:,-1]-P[:,-2]
   self.put(P,unit(np.cross(U,V)),f,c,l)
  else:
   p=P.reshape(-1,3)[f];n=unit(np.cross(p[:,1]-p[:,0],p[:,2]-p[:,0]));self.put(p,np.repeat(n,3,axis=0),np.arange(len(p)*3),c,l)
 def box(self,p,d,c,l=0,M=I):
  self.put((boxpts*d)@M.T+p,boxn@M.T,boxi,c,l)
 def pipe(self,P,r,c,l=0,n=9,smooth=True,closed=False):
  P=A(P,dtype=float);D=np.roll(P,-1,0)-np.roll(P,1,0)
  if not closed:D[0]=P[1]-P[0];D[-1]=P[-1]-P[-2]
  D=unit(D);K=I[np.argmin(np.max(np.abs(D),0))];U=unit(np.cross(D,K));V=np.cross(D,U);a=np.arange(n)*tau/n;Q=P[:,None,:]+(np.cos(a)[None,:,None]*U[:,None,:]+np.sin(a)[None,:,None]*V[:,None,:])*np.array(r).reshape(-1,1,1);self.surf(Q,c,l,True,smooth,closed)
 def beam(self,a,b,r,c,l=0,n=10,r2=None,cap=True):
  a=A(a);b=A(b);D=unit(b-a);U=unit(np.cross(D,I[np.argmin(abs(D))]));V=np.cross(D,U);co,si=circ(n);p=co*U+si*V;q=a+p*r;h=b+p*(r if r2 is None else r2);self.surf([q,h],c,l,smooth=n>9)
  if cap:self.flat(q,c,l);self.flat(h,c,l)
 def ball(self,p,r,c,l=0,n=20,m=12,M=I):
  B=ball(n,m);self.put((B*r)@M.T+p,unit(B/r)@M.T,topo(m+1,n,True,False),c,l)
 def ring(self,p,R,r,c,l=0,M=I,n=48,k=7,span=(0,tau)):
  a=np.linspace(*span,n+1)[:,None];P=p+R*(np.sin(a)*M[:,1]+np.cos(a)*M[:,2]);self.pipe(P,r,c,l,k)
 def loft(self,s,c,l=0,n=12,axis=0,smooth=False,cap=True,ph=.5):
  # section = axial position, centre u/v, radius u/v
  a=tau*(np.arange(n)+ph)/n;S=A(s);P=np.empty((len(S),n,3));P[:,:,axis]=S[:,0:1];P[:,:,(axis+1)%3]=S[:,1:2]+S[:,3:4]*np.cos(a);P[:,:,(axis+2)%3]=S[:,2:3]+S[:,4:5]*np.sin(a);self.surf(P,c,l,smooth=smooth)
  if cap:self.flat(P[0],c,l);self.flat(P[-1],c,l)
@lru_cache(None)
def topo(r,k,closed,loop):
 a=np.arange(r*k).reshape(r,k)[:r-1+int(loop),:k-1+int(closed)].ravel();b=np.where(a%k==k-1,a+1-k,a+1);d=(a+k)%(r*k);e=(b+k)%(r*k);return np.stack([a,b,d,b,d,e],1).reshape(-1,3)
@lru_cache(None)
def circ(n):
 a=np.arange(n)[:,None]*tau/n;return np.cos(a),np.sin(a)
@lru_cache(None)
def ball(n,m):
 a=np.linspace(-pi/2,pi/2,m+1)[:,None];b=np.arange(n)*tau/n;return np.stack([np.cos(a)*np.cos(b),np.sin(a)+b*0,np.cos(a)*np.sin(b)],-1).reshape(-1,3)
boxpts=[];boxn=[];boxi=[]
for a in range(3):
 for h in [-1,1]:
  f=len(boxpts);boxi.extend([(f,f+1,f+2),(f,f+2,f+3)])
  for u,v in [(-1,-1),(1,-1),(1,1),(-1,1)]:boxpts.append(np.roll([h,u,v],a)*.5);boxn.append(I[a]*h)
boxpts=A(boxpts);boxn=A(boxn)

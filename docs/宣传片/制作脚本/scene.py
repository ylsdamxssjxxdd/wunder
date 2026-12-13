from utils import *
import canvas as c
from canvas import G,pt,vec,ez,clamp,mix,glow,graph
from hull import vessel
loaded=set()
def load(k,fn):
 if k in loaded:return
 v,i=fn();v=np.ascontiguousarray(v,'f');i=np.ascontiguousarray(i,'I');assert i.max()<len(v) and np.isfinite(v).all();
 G.loadmesh(k,len(v),i.size,pt(v),pt(i));loaded.add(k)
def camera(C):
 global cam
 p=A(C[:3]);f=C[6];z=unit(C[3:6]-p);x=unit(np.cross(z,Y));y=np.cross(z,x);a=radians(C[7]);u=cos(a)*x+sin(a)*y;v=cos(a)*y-sin(a)*x;cam=(p,u,v,z,f);c.cam=(p,A([u*f,v*f,z]).T)
def rig():return np.tile(np.eye(4,dtype='f'),(32,1,1))
def mat(M=I,t=(0,0,0),o=(0,0,0)):
 a=np.eye(4);a[:3,:3]=M;a[:3,3]=A(t)+A(o)-M@o;return a
def draw(k,j,mode,sky=0,nt=0,h=33,adv=0,ring=.55,sun=.0,scan=0,x=0,z=0,near=.16,lateral=0.):
 p,u,v,d,f=cam;G.draw(k,vec(24,*p,f,*u,nt,*v,h,*d,adv,ring,sun,scan,mode,x,z,near,lateral),pt(j),sky);c.fx[3]=1
def look(a,b,q):return A(a)+(A(b)-a)*q
import wake


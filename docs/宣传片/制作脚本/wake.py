"""Two independent wingtip histories. No centre emitter or ground ribbons."""
from utils import *
import canvas as c

def wing_points():
 v=np.fromfile('verts','f').reshape(-1,7)[:,:3]
 # Select the actual trailing edge vertex within one model unit of each outermost tip.
 points=[]
 for sign in (-1,1):
  z=v[:,2]*sign;tip=v[z>z.max()-1.0];points.append(tip[tip[:,0].argmin()])
 return np.asarray(points,dtype=np.float64)
anchors=wing_points();age=np.linspace(0,1,241)[:,None];idx=topo(len(age),2,False,False)

def stream(cam,path,m,night,visibility=1.):
 eye,u,v,f,lens=cam;ts=c.T;seq=[]
 for ix in range(2):
  centre=path[:,ix];tangent=unit(np.gradient(centre,axis=0));side=unit(np.cross(unit(eye-centre),tangent));
  # The leading edge is pinned to one wing vertex. Only the old tip vortex is allowed to widen.
  w=(1.68+7.9*age**1.27)*(1.+age*.12*np.sin(age*20-ts*1.83))
  arr=np.ones((len(centre),2,8),'f');arr[:,0,:3]=centre-side*w;arr[:,1,:3]=centre+side*w
  # Soften the ribbon where the near tip is lifting the surface tiles.
  clear=np.clip((centre[:,1]-2.)/10.,0.,1.)
  clear=clear*clear*(3.-2.*clear)
  history=np.clip((age.ravel()-.10)/.24,0.,1.)
  clear=clear+(1.-clear)*history*history*(3.-2.*history)
  arr[:,:,1]=np.maximum(.06,arr[:,:,1]);arr[:,:,4]=age;arr[:,:,5]=[-1,1];arr[:,:,6]=(visibility*(.12+.88*clear))[:,None];arr[:,:,7]=night
  seq.append(arr.reshape(-1,8)[idx])
 vbo=np.ascontiguousarray(np.concatenate(seq));c.G.stream(vbo.size//8,c.pt(vbo),c.vec(16,*eye,lens,*u,0,*v,0,*f,0))

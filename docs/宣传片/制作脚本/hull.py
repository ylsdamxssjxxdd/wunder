from utils import *
def vessel():
 raw=np.fromfile('verts','f').reshape(-1,7);v=np.zeros((len(raw),12),'f');v[:,:6]=raw[:,:6];v[:,10]=raw[:,6];v[:,11]=np.fromfile('ao','f');return v,np.fromfile('inds','I').reshape(-1,3)

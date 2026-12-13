import struct,json,numpy as np
f=open('wunder.glb','rb');f.seek(12);le=struct.unpack('I',f.read(4))[0];f.read(4);d=json.loads(f.read(le));f.read(8);buf=f.read()
def a(i):
 ac=d['accessors'][i];v=d['bufferViews'][ac['bufferView']];k={'VEC3':3,'SCALAR':1}[ac['type']];return np.frombuffer(buf,'f4' if k==3 else 'u4',ac['count']*k,offset=ac.get('byteOffset',0)+v.get('byteOffset',0)).reshape((-1,k))
parts=[]
def rec(i,m):
 n=d['nodes'][i];m=m@np.array(n.get('matrix',np.eye(4))).reshape(4,4).T
 if 'mesh'in n:
  j=n['mesh'];p=d['meshes'][j]['primitives'][0];t=p['attributes'];q=a(t['POSITION'])@m[:3,:3].T+m[:3,3];N=a(t['NORMAL'])@np.linalg.inv(m[:3,:3]);N/=np.maximum(np.linalg.norm(N,axis=1,keepdims=True),1e-8);parts.append((j,q,N,a(p['indices']).ravel()))
 for c in n.get('children',[]):rec(c,m)
rec(0,np.eye(4));pts=np.concatenate([q for _,q,_,_ in parts]);orig=(pts.max(0)+pts.min(0))/2;sc=200/np.ptp(pts,axis=0).max()
for j,q,N,I in parts:q[:]=(q-orig)*sc
vtx=np.concatenate([np.column_stack((q,N,np.full(len(q),j))) for j,q,N,I in parts]).astype('f4'); idx=[];off=0
for j,q,N,I in parts:idx.append(I+off);off+=len(q)
idx=np.concatenate(idx).astype('u4');vtx.tofile('verts');idx.tofile('inds')

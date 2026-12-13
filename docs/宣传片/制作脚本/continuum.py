"""Place the illustrated objects in the same coordinate system as the ship and its trails."""
import numpy as np
import math
import canvas as c
import scene as sc

QUAD = np.array([[-.5,-.5,0.,1.],[.5,-.5,1.,1.],[.5,.5,1.,0.],
                 [-.5,-.5,0.,1.],[.5,.5,1.,0.],[-.5,.5,0.,0.]])


def plate(texture, pos, right, up, mode=0, opacity=1., phase=0.):
    eye,u,v,d,focal = sc.cam
    mesh=np.zeros((len(QUAD),8),dtype='f4')
    mesh[:,:3]=pos+QUAD[:,0:1]*right+QUAD[:,1:2]*up
    mesh[:,3]=1.
    mesh[:,4:6]=QUAD[:,2:4]
    c.G.world_plate(texture.id,c.pt(mesh),c.vec(16,*eye,focal,*u,0,*v,0,*d,0),c.vec(4,mode,opacity,phase,0))


def little_shadow(pos,width,depth,opacity):
    plate(c.pic('block'),np.array([pos[0]+12,.04,pos[2]-9]),[width,0,0],[0,0,depth],mode=1,opacity=opacity)


def glyphs(centre,elapsed,progress):
    segments=[]
    for number in range(64):
        phase=number/64*math.tau+elapsed*.42
        radius=54.+38.*(number%3)+progress*28.
        base=centre+np.array([radius*math.cos(phase),17.+16.*math.sin(phase*2.),radius*math.sin(phase)])
        for bit in range(6):
            lo=base+np.array([-4.,bit*2.6,0.]); hi=lo+np.array([8.,0.,0.]);
            if number>>bit&1:segments.extend((lo,hi))
            else:segments.extend((lo,lo+[3.,0.,0.],hi-[3.,0.,0.],hi))
    xy,depth=c.project(np.array(segments))
    endpoints=xy.reshape(-1,2,2)
    delta=endpoints[:,1]-endpoints[:,0]
    sideways=sc.unit(np.stack([-delta[:,1],delta[:,0]],axis=1))*1.34
    corners=np.stack((endpoints[:,0]+sideways,endpoints[:,0]-sideways,
                      endpoints[:,1]+sideways,endpoints[:,1]-sideways),axis=1)
    verts=np.zeros((len(corners),6,8),dtype='float32')
    verts[:,:,:2]=corners[:,[0,1,2,1,3,2]]
    verts[:,:,4:7]=(.44,.163,.022)
    verts[:,:,7]=.82*np.all(depth.reshape(-1,2)>1,axis=1)[:,None]
    c.line(verts.reshape(-1,8),points=2,add=0)

"""Translucent hexagonal membranes in world space, depth tested against the ship."""
import numpy as np
import canvas as c

quad=np.array([[-1.22,-1.05],[1.22,-1.05],[1.22,1.05],[-1.22,-1.05],[1.22,1.05],[-1.22,1.05]])

def barrier(cam, pos, orientation, q):
    eye,right,up,view,lens=cam
    direction,vertical,lateral=orientation.T
    # The advancing pulse travels across each hexagon; later layers respond a beat later.
    strips=[]
    for i in range(5):
        entry = c.ez((q-.045*i)/.18)
        retreat = c.ez((q-.62-.028*i)/.25)
        opacity = entry*(1.-retreat)*(.76-.105*i)
        if opacity < .001:
            continue
        distance = 157. - 104.*c.ez(q/.58) + i*23. + retreat*(60.+21.*i)
        radius = 118.+9.5*i+retreat*56.
        pulse = .04+1.2*c.ez((q-.045*i)/.39)
        center=pos+direction*distance+vertical*9.
        points=center+quad[:,0:1]*lateral*radius+quad[:,1:2]*vertical*radius
        v=np.ones((6,8),dtype='f4')
        v[:,:3]=points
        v[:,4:6]=quad
        v[:,6]=opacity
        v[:,7]=pulse
        strips.append((float((center-eye)@view),v))
    if strips:
        geometry=np.ascontiguousarray(np.concatenate([v for _,v in sorted(strips,key=lambda pair:pair[0],reverse=True)]))
        c.G.field_mesh(len(geometry),c.pt(geometry),c.vec(16,*eye,lens,*right,0,*up,0,*view,0))

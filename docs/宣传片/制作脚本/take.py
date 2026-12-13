"""One camera samples the same continuous flight throughout each film."""
import math
from functools import lru_cache
import numpy as np
import canvas as c
import scene as sc
import flightpath as route
from staging import camera_at, panorama_weight
from surface import lifted
import wake
from continuum import plate,little_shadow,glyphs
from field import barrier
from storyfx import bay_state
from framing import compose

@lru_cache(None)
def cloud():
    rng=np.random.default_rng(932)
    vertices=np.fromfile('verts','f').reshape(-1,7)
    goal=vertices[rng.choice(len(vertices),21000,replace=False),:3].copy()
    direction=sc.unit(rng.normal(size=goal.shape))
    spread=direction*rng.uniform(61.,190.,size=(len(goal),1))
    color=np.where((rng.random((len(goal),1))>.77),[.86,.32,.09],[.16,.38,.67])
    return goal,spread,color,rng.random(len(goal))


def particles(t,centre,pose):
    end=1.-c.ez((t-5.05)/2.05)
    if end<=0:return
    goal,start,ink,rand=cloud()
    assemble=c.ez((t-2.81)/3.05)
    ang=(1.-assemble)*(2.4+rand*3.1)
    x=start[:,0]*np.cos(ang)-start[:,2]*np.sin(ang)
    z=start[:,0]*np.sin(ang)+start[:,2]*np.cos(ang)
    scatter=np.column_stack((x,start[:,1],z))
    xyz=centre+(goal+scatter*(1.-assemble)**1.5)@pose.T
    xy,depth=c.project(xyz)
    points=np.ones((len(goal),8),dtype='f4')
    points[:,:2]=xy;points[:,2]=np.clip(1.+(2.7+2.55*rand)*sc.cam[4]/np.maximum(depth,15)*.35,1.6,8.)
    points[:,4:7]=ink;points[:,7]=end*(.50+.50*rand)*(depth>10)*c.ez((t-1.52)/.83)
    c.line(points,points=1,add=0)


def line3d(starts,ends,color,opacity):
    xy,depth=c.project(np.stack((starts,ends),axis=1).reshape(-1,3))
    lines=np.ones((len(xy),8),'f');lines[:,:2]=xy
    lines[:,4:7]=color;lines[:,7]=opacity*(depth>1.)
    c.line(lines,add=0)

BRIDGE=np.array([76.0,9.2,1.1])


def projection(t,centre,attitude,opacity):
    source=centre+attitude@BRIDGE
    screen=source+np.array([-21.,43.,27.])
    right,up=sc.cam[1],-sc.cam[2]
    width,height=84.,46.
    if c.W < c.H:
        screen=source+np.array([-41.,57.,17.])
        width,height=70.,38.3
    lower=screen-up*height*.48
    foot=lower+right*np.array([[-24.],[-12.],[0.],[12.],[24.]])
    start=np.repeat(source[None,:],len(foot),axis=0)
    line3d(start,foot,(.14,.52,.73),opacity*.79)
    mesh=np.ones((6,8),dtype='f4')
    mesh[:,:3]=[source-right*1.8,source+right*1.8,foot[-1],source-right*1.8,foot[-1],foot[0]]
    mesh[:,4:6]=[(0.,0.),(1.,0.),(1.,1.),(0.,0.),(1.,1.),(0.,1.)]
    eye,u,v,d,lens=sc.cam
    c.G.world_plate(c.pic('block').id,c.pt(mesh),c.vec(16,*eye,lens,*u,0,*v,0,*d,0),c.vec(4,3.,opacity,(t*.35)%1.7,0.))
    plate(c.pic('pilot'),screen,right*width,up*height,mode=2,opacity=opacity,phase=(t*.35)%1.7)
    for p,a in [(source,opacity),(lower,opacity*.39)]:
        xy,z=c.project(p)
        if z>3:c.glow(*xy,.31,(.14,.70,.85),a,.32)


def envelope(t,start,end,ramp=.7):
    return c.ez((t-start)/ramp)*(1.-c.ez((t-end+ramp)/ramp))


def artifact(t,length,centre,origin):
    window=(7.1,9.65,8.1) if length==55 else (11.,26.,18.5)
    start,end,spot=window
    opacity=envelope(t,start,end,.67 if length==55 else 2.0)
    if opacity<=.001:return
    p=route.poses(spot,length)[0]-origin+np.array([13.,14.,104.])
    p[1]=70.+3.*math.sin(t*.83)
    # The page clears the caption line while the hexagrams continue in the air.
    page=opacity
    if length==180:
        p[1]+=26.*c.ez((t-15.)/4.)
        page*=1.-c.ez((t-19.1)/2.2)
    little_shadow(p,291.,192.,page*.25)
    plate(c.pic('Scrolls'),p,[162,0,0],[0,64,-55],opacity=page,phase=(t*.15)%1.8)
    if length==180 and t>17.:glyphs(p+[5.,32.,-4.],t-17.,min(1.,(t-17.)/11.))


def shot(t,length):
    """No scene graph or camera cuts. Timed elements enter the continuous shot."""
    first,last=route.ASCENT[length]
    q=float(route.rise(t,length))
    red=c.ez((q-.827)/.16)
    world,attitude=route.poses(t,length)
    origin=world*np.array([1.,0.,1.]); centre=world-origin
    rel=camera_at(t,length)
    cockpit=envelope(t,9.,15.2,1.15) if length==55 else envelope(t,43.3,55.,1.5)
    bay=bay_state(t,length,world)
    c.G.set_bay(c.vec(4,*bay))
    compose(rel,attitude)
    sc.camera(np.r_[centre+rel[:3],centre+rel[3:6],rel[6:]])
    sc.load(1,sc.vessel)
    rig=sc.rig(); rig[:]=sc.mat(attitude,centre)
    formed=c.ez((t-3.63)/2.72)
    controls=[-1.,0.,-1000.-formed if t<6.36 else 0.]
    if first-2.5<t<last+1.0:
        gate=route.poses(first,length)[0]-origin
        controls=[2000.+725.-centre[1],gate[0],gate[2]+12.]
    panorama=panorama_weight(t,length)
    c.G.set_launch(c.vec(4,0.,centre[1]+12.,0.,panorama))
    sc.draw(1,rig,1,1,red,centre[1],origin[0],*controls,lateral=origin[2])
    lifted(t,length,origin)
    if t>=4.65:
        history_span=c.mix(14.5 if length==55 else 22.5,7.2,math.sin(math.pi*q)**2)
        history_span=min(t-4.38,history_span+13.*panorama)
        hs,rot=route.poses(t-wake.age.ravel()*history_span,length)
        path=hs[:,None,:]-origin+wake.anchors@rot.transpose(0,2,1)
        wake.stream(sc.cam,path,rot,red,1.-bay[0]*(1.-c.ez((bay[3]-1.28)/1.3)))
    artifact(t,length,centre,origin)
    if cockpit>.001:projection(t,centre,attitude,cockpit*(1.-bay[0]))
    boundaries=[] if length==55 else [(31.,43.9),(112.,123.85)]
    for start,end in boundaries:
        if start<t<end:
            phase=(t-start)/(end-start)
            barrier(sc.cam,centre,attitude,phase)
    particles(t,centre,attitude)
    if t<3.72:
        scale=(1.04-.12*c.ez(t/3.3))*min(1.,c.VIEW_WIDTH/1580.)
        c.graph(13,960,380,scale,t=t,o=1.)
    c.fx[:2]=[.15,.0]
    return red>.50 or .59<q<1. or (bay[0]>.51 and bay[2]<.87)

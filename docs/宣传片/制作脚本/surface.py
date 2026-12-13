"""World-anchored hex tiles lifted by a passing wingtip."""
from functools import lru_cache
import numpy as np

PASSES = {55: ((27.15, 2.18, 1.), (31.0, 1.56, -1.)),
          180: ((28.5, 3.18, 1.), (80.3, 3.48, -1.), (102.5, 4.18, 1.))}
PITCH = 21.5
ROW = PITCH * np.sqrt(3.) * .5
LIFT_TIME = 1.42
ANGLES = np.arange(6)*np.pi/3. + np.pi/6.
HEX = np.column_stack((np.cos(ANGLES), np.sin(ANGLES))) * (2./np.sqrt(3.))
TOP = np.column_stack((np.full(6, 6), np.arange(6), (np.arange(6)+1)%6)).ravel()
SIDES = np.column_stack((np.arange(6), (np.arange(6)+1)%6, np.arange(6)+7,
                        (np.arange(6)+1)%6, (np.arange(6)+1)%6+7, np.arange(6)+7)).ravel()
FACES = np.r_[TOP, SIDES]


def banks(t, duration):
    times = np.asarray(t, dtype=float)
    amount = np.zeros_like(times)
    side = np.zeros_like(times)
    for center, width, wing in PASSES[duration]:
        u = np.clip(1. - abs(times - center) / width, 0., 1.)
        roll = np.sin(u * np.pi * .5)**2
        amount = np.maximum(amount, roll)
        side += roll * wing
    return amount, side


@lru_cache(maxsize=6)
def tiles_for(duration, index):
    from flightpath import poses
    from wake import anchors
    center, half_window, side = PASSES[duration][index]
    times = np.linspace(center-half_window, center+half_window, int(180*half_window)+1)
    position, rotation = poses(times, duration)
    contact = position + rotation @ anchors[int(side > 0)]
    power = np.clip((6.0-contact[:,1])/5.65, 0., 1.)
    times, contacts, power = times[power>0.], contact[power>0.][:,[0,2]], power[power>0.]
    reach = 25.
    start = np.floor((contacts.min(axis=0)-reach)/[PITCH,ROW]).astype(int)
    end = np.ceil((contacts.max(axis=0)+reach)/[PITCH,ROW]).astype(int)
    ix, iz = np.meshgrid(np.arange(start[0],end[0]+1),np.arange(start[1],end[1]+1))
    cells = np.column_stack((((ix+(iz%2)*.5)*PITCH).ravel(), (iz*ROW).ravel()))
    distance = np.linalg.norm(cells[:,None,:]-contacts[None,:,:],axis=-1)
    nearest = distance.argmin(axis=1)
    strength = power[nearest]*(1.-np.clip(distance[np.arange(len(cells)),nearest]/reach,0.,1.)**2)
    rng = np.random.default_rng(duration*17+index*907)
    random = rng.random(len(cells))
    select = strength>.27+.22*random
    time = times[nearest] + .025 + .09*(1.-strength)
    return np.column_stack((cells,time,strength,random))[select]


def lifted(t, length, origin):
    import canvas as c
    import scene as sc
    visible = []
    for index,(center,half_window,_) in enumerate(PASSES[length]):
        if center-half_window<t<center+half_window+LIFT_TIME:
            tiles = tiles_for(length,index)
            age = t-tiles[:,2]
            visible.append(tiles[(age>0.)&(age<LIFT_TIME)])
    if not visible:
        return
    tiles = np.concatenate(visible)
    if not len(tiles):
        return
    x,z,birth,power,seed = tiles.T
    progress = (t-birth)/LIFT_TIME
    rise = np.clip(progress/.26,0.,1.)
    fall = np.clip((1.-progress)/.44,0.,1.)
    arc = rise*rise*(3.-2.*rise)*fall*fall*(3.-2.*fall)
    height = .25+arc*(8.+17.*power)
    tilt = arc*(seed-.5)*1.2
    yaw = arc*(seed-.5)*.55
    vertices = np.vstack((HEX,[0.,0.]))
    u,v = (vertices[None,:,:]*(PITCH*(.485-.014*arc))[:,None,None]).transpose(2,0,1)
    coords = np.ones((len(tiles),13,8),dtype='f4')
    coords[:,:7,0] = (x-origin[0])[:,None]+u*np.cos(yaw)[:,None]-v*(np.cos(tilt)*np.sin(yaw))[:,None]
    coords[:,:7,2] = (z-origin[2])[:,None]+u*np.sin(yaw)[:,None]+v*(np.cos(tilt)*np.cos(yaw))[:,None]
    coords[:,:7,1] = np.maximum(.12,height[:,None]+v*np.sin(tilt)[:,None])
    coords[:,:7,4:6] = vertices
    coords[:,:7,6] = seed[:,None]*.43
    coords[:,:7,7] = np.minimum(1.,arc*3.3)[:,None]
    coords[:,7:] = coords[:,:6]
    coords[:,7:,1] = np.maximum(.04,coords[:,7:,1]-.8)
    coords[:,7:,6] += .52
    eye,right,up,look,focal = sc.cam
    order = np.argsort((coords[:,6,:3]-eye) @ look)[::-1]
    mesh = np.ascontiguousarray(coords[order][:,FACES,:].reshape(-1,8))
    c.G.lifted_cells(len(mesh),c.pt(mesh),c.vec(16,*eye,focal,*right,0,*up,0,*look,0))

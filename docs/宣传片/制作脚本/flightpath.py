"""A single flight integrates position, bank and ascent on the presentation clock."""
import numpy as np
from surface import bank_weight

ASCENT = {55: (33., 41.3), 180: (124., 144.)}

def smooth(x):
    u=np.clip(x,0.,1.);return u*u*(3.-2.*u)

def rise(t,length):
    a,b=ASCENT[length]; return np.clip((t-a)/(b-a),0.,1.)

def poses(t,length):
    t=np.asarray(t,dtype=float);a,b=ASCENT[length];q=rise(t,length)
    slow=np.maximum(0.,t-(a-3.));stop=np.minimum(slow,3.)
    horizontal=43.*(t-stop*stop/6.-np.maximum(t-a,0.))+28.*np.maximum(t-b,0.)**1.1
    north=17.*np.sin(t*.146)*(1.-smooth(q/.22))+12.*smooth(q/.22)
    altitude=46.+4.*np.sin(t*.34)*(1.-smooth(q/.28))+1474.*q**1.71
    elapsed=np.maximum(t-b,0.)
    altitude+=15.*elapsed+(1474.*1.71/(b-a)-15.)*(-np.expm1(-elapsed*1.5))/1.5
    pitch=.034+1.506*smooth(q/.26)-1.24*smooth((t-b)/(6.3 if length==55 else 18.))
    yaw=-.075*np.cos(t*.146)*(1.-smooth(q/.20))
    bank=.10*np.sin(t*.32)*(1.-smooth(q/.24))+np.pi*2*smooth((q-.11)/.55)
    graze=bank_weight(t,length)
    bank=bank*(1.-graze)+.572*graze
    cy,sy=np.cos(yaw),np.sin(yaw);cp,sp=np.cos(pitch),np.sin(pitch);cb,sb=np.cos(bank),np.sin(bank)
    f=np.stack((cy*cp,sp,-sy*cp),axis=-1)
    up=np.stack((-cy*sp*cb+sy*sb,cp*cb,sy*sp*cb+cy*sb),axis=-1)
    across=np.cross(f,up)
    # Ease to the altitude of the fully banked tip. Using the instantaneous
    # tip instead makes the hull bob twice during entry and recovery.
    tip_y=sp*27.584-cp*(.473*np.cos(.572)+82.132*np.sin(.572))
    altitude=altitude*(1.-graze)+(.35-tip_y)*graze
    return np.stack((horizontal,altitude,north),axis=-1),np.stack((f,up,across),axis=-1)

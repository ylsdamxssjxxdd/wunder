"""Original instrumental score, synthesized in 48 kHz stereo."""
import sys
import wave
from whale import sing
import numpy as np
from functools import lru_cache
from score_dsp import SR, TAU, add, hz, bell, gate, strings, piano, impact, stereo_reverb, reverse_swell, whoosh

# D minor, Bb major, F major, E half diminished, A, D major, G major and B minor.
harmony=[(38,[50,57,62,65,69]), (34,[46,53,58,62,65,69]),
         (41,[48,53,57,60,65,67]), (40,[46,52,55,57,62]),
         (33,[45,52,57,61,64,67]), (38,[50,57,62,66,69,76]),
         (43,[47,55,59,62,69,74]), (35,[47,54,59,62,66,73]),
         (33,[45,52,57,62,64,69])]

@lru_cache(maxsize=160)
def pipe(note, duration, register):
    t = np.arange(round((duration + 1.25)*SR)) / SR
    f = hz(note)
    phase = f*TAU*t + .054*np.sin(4.1*TAU*t)
    signal = np.sin(phase) + .36*np.sin(2*phase+.72) + .17*np.sin(3*phase-.84)
    signal += .14*np.sin(4*phase) + .06*np.sin(6*phase+.27)
    if register:
        signal += .39*np.sin(phase*2.0026+1.2) + .12*np.sin(phase*3.9976+.31)
    signal *= gate(len(t), duration, .37, 1.24)
    return (signal*.183).astype('f')

@lru_cache(maxsize=192)
def chant(note, duration, voice):
    f = hz(note)
    n = round((duration+1.5)*SR)
    t = np.arange(n)/SR
    phase = TAU*(f*t)+.28*np.sin(5.36*TAU*t+voice*2.3)
    # Wide vowels shift towards more open resonances on the sustained part of each note.
    a = np.clip((t-.1)/1.65,0,1)*(1.+np.sin(t*.77)*.058)
    o = np.zeros(n)
    F = [(.78,377+265*a,190),(0.36,895+274*a,218),(.18,2573-293*a,350)]
    for h in range(1,min(17,int(4900/f))+1):
        w = .15/h**1.23
        for amount,center,width in F:
            w += amount*np.exp(-((h*f-center)/width)**2)/h**.58
        o += w*(.66*np.sin(h*phase+.49*h)+.24*np.sin(h*phase*(1.+(voice-1)*.00074)+voice*.61*h))
    o *= gate(n,duration, .41+.16*voice,1.4) * (.78+.22*np.sin(t*2.5+.4)**2)
    return (o*.238).astype('f')


def smooth(x):
    x = np.clip(x, 0., 1.)
    return x*x*(3.-2.*x)


def arrange_harmony(bus, points):
    # Extend each phrase around its cut. A note shared by two chords is held
    # through the change, while new pitches fade in against the old ones.
    from collections import defaultdict

    voices = defaultdict(list)
    for start, end in zip(points, points[1:]):
        a, chord_index, air, energy = start
        z = end[0]
        bass, notes = harmony[chord_index]
        organ = .105 + .065*energy
        voices[(0,bass)].append((a,z,organ))
        voices[(0,bass-12)].append((a,z,organ*.31))
        for j,note in enumerate(notes):
            voices[(0,note)].append((a,z,organ*(.71 if j>2 else .85)))
            voices[(1,note)].append((a,z,.045 + .51*air))
            voices[(2,note)].append((a,z,(.04+.32*energy)*(1 if j<3 else .61)))

    for (kind,note), regions in voices.items():
        groups=[]
        for a,z,level in regions:
            if groups and a <= groups[-1][-1][1] + .0005:
                groups[-1].append((a,z,level))
            else:
                groups.append([(a,z,level)])
        for group in groups:
            first,last = group[0][0],group[-1][1]
            attack = (.46,.73,.61)[kind]
            release = (1.0,1.47,1.14)[kind]
            offset = max(0.,first-attack)
            duration = round(last+release-offset,3)
            if kind==0:
                signal=pipe(note,duration,note>51)
            elif kind==1:
                signal=chant(note,duration,note%3)
            else:
                signal=strings(note,duration,.42,.44,.05,.74)
            t=offset+np.arange(len(signal))/SR
            weight=np.full(len(t),group[0][2],dtype='f')
            for previous, current in zip(group,group[1:]):
                boundary=current[0]
                weight+=(current[2]-previous[2])*smooth((t-boundary+.64)/1.28)
            weight*=smooth((t-first+attack)/max(.04,attack))
            weight*=1.-smooth((t-last)/release)
            pan=0. if note<44 else ((note*13 + kind*7)%11-5)*.099
            add(bus,signal*weight,offset,pan)

    # Connect successive phrases with a quiet, steady fifth in the organ.
    duration=points[-1][0]
    for note,pan in ((50,-.18),(57,.18)):
        add(bus,pipe(note,round(duration-.35,3),0),0,pan,.034)


def ornaments(b,t0,t1,idx,energy,variant):
    bass,n=harmony[idx]
    add(b,bell(n[2]+12, 3.8, .37+energy*.25),t0+.06,-.29, .24+energy*.21)
    if t1-t0>3.2:
        # An ascending three-note motif with different closing notes for each chapter.
        beats=[.0,.98,2.5] if t1-t0>4.9 else [.0,.88,1.96]
        tune=[n[-2],n[-1],n[2]+12] if variant%3<2 else [n[-1],n[2]+12,n[3]+12]
        for j,(dt,pitch) in enumerate(zip(beats,tune)):
            add(b,piano(pitch,2.45,.34+energy*.15),t0+dt,(-.25,.41,-.16)[j],.4+energy*.10)
            if energy>.43:
                add(b,chant(pitch,1.95,j),t0+dt+.1,(-.46,.48,-.29)[j],.19*energy)


def score(seconds,points,accents):
    b=np.zeros((2,SR*seconds),dtype='f')
    air_bus=np.zeros_like(b)
    arrange_harmony(b,points)
    for i,((a,k,air,energy),(z,*_)) in enumerate(zip(points,points[1:])):
        if z-a>=2.6 and i%2==0: ornaments(air_bus,a+.28,z,k,energy*.72,i)
    for a,weight in accents:
        add(b,reverse_swell(2.9,.21),a-2.9,0,.056*weight)
        add(b,impact(.36),a,0,.096*weight)
        add(air_bus,bell(74,4.8,.64),a+.10,.22,.25*weight)
    for t,k in [(0.,38),(4.08,50),(8.05,62)]:
        add(air_bus,bell(k,4.6,.55),t,-.36,.22)
    b+=air_bus
    # Add a spacious late field plus distinct early reflections while preserving the fanfare attacks.
    tap=np.zeros_like(b)
    for shift,factor,flip in [(.055,.17,True),(.092,.12,False),(.174,.13,True),(.311,.079,False),(.483,.06,True),(.751,.039,False),(1.22,.027,True)]:
        k=round(shift*SR)
        tap[:,k:]+=b[::-1 if flip else 1,:-k]*factor
    b+=tap
    wet=stereo_reverb((air_bus[0]*.55+air_bus[1]*.45),send=.085,seconds=3.2,decay=1.07)
    b+=wet.astype('f')
    b*=.89/max(np.max(np.abs(b)),.01)
    b[:,:9000]*=np.linspace(0,1,9000)
    b[:,-115200:]*=1.-smooth(np.linspace(0.,1.,115200))
    b=np.tanh(1.2*b)*.971
    sing(b, seconds)
    with wave.open(f'mix{seconds}.wav','wb') as wav:
        wav.setparams((2,2,SR,0,'NONE',''))
        wav.writeframes((b.T*32767).round().astype('<i2').tobytes())
    print(seconds, 's, sample peak',round(20*np.log10(np.abs(b).max()),2),flush=True)

short=[(0,0,0,.03),(4,1,.09,.08),(8,3,.08,.12),(10,0,.13,.18),(13,4,.13,.24),(16,5,.54,.75),
       (20,6,.48,.65),(24,7,.45,.65),(28,8,.31,.47),(32,5,.23,.36),(36,6,.28,.4),(40,8,.20,.26),
       (44,5,.60,.81),(48,6,.55,.73),(52,8,.51,.66),(53,5,.78,1.),(56,5,.24,.18),(60,0,0,0)]

chapters=[
 (0,12,[0,1,3],.05,.05), (12,32,[0,1,2,3,4],.17,.11), (32,40,[0,2],.27,.17),
 (40,53,[3,1,4],.24,.27), (53,60,[0,8],.04,.01), (60,76,[0,1,6,8],.22,.16),
 (76,80,[4],.30,.38), (80,100,[5,6,7,8,5],.61,.77), (100,124,[5,6,5,7,6,8],.23,.32),
 (124,128,[8],.35,.59), (128,150,[5,7,6,5,8],.27,.43), (150,176,[5,6,7,8,5,6],.24,.30),
 (176,192,[7,6,5,8],.33,.43), (192,212,[5,6,7,6,8],.30,.44),
 (212,232,[0,1,3,0,4],.37,.48), (232,240,[3,4],.46,.56), (240,252,[7,6,8],.27,.33),
 (252,264,[5,6,8],.54,.70), (264,272,[5,6],.75,.88), (272,280,[7,8],.39,.49),
 (280,294,[5,6,8,5],.84,1.), (294,300,[5],.23,.17)]
long=[]
for a,z,notes,air,power in chapters:
    for j,k in enumerate(notes):
        long.append((round(a+(z-a)*j/len(notes),3),k,air,power))
long.append((300,0,0,0))
if __name__=='__main__':
    for length in map(int,sys.argv[1:] or ['60','300']):
        if length==60: score(60,short,[(16,.70),(47,.57),(53,.66)])
        elif length==300: score(300,long,[(12,.21),(80,.78),(128,.53),(212,.33),(245,.48),(264,.59),(280,.71)])
        else: raise ValueError(length)

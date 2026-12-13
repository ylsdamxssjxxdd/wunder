"""Wunder's call. Synthesize an articulated glissando and its underwater reflections."""
import numpy as np
from score_dsp import SR, TAU, stereo_reverb

# Start time, dry length, fundamental, peak loudness, and vocal contour.
# Phrases leave room for the answering bells in the score.
CALLS = {
    55: [(2.7, 3.6, 97., .78, 'wake'), (15.42, 4.35, 110., 1., 'rise'),
         (43.65, 4.95, 98., .97, 'answer')],
    180: [(2.9, 4.5, 97., .75, 'wake'), (59.95, 5.6, 110., .98, 'rise'),
          (85.3, 4.8, 87., .68, 'wake'), (131.65, 5.9, 98., .85, 'rise'),
          (165.65, 6.1, 98., 1., 'answer')],
}
CONTOURS = {
    'wake':   (.86, 1.04, 1.31, 1.46, 1.35, .91, .78),
    'rise':   (.73, .92, 1.21, 1.61, 1.99, 1.64, 1.08),
    'answer': (1.02, 1.32, 1.88, 2.00, 1.50, 1.02, .76),
}


def ease(x):
    x = np.clip(x, 0., 1.)
    return x*x*(3.-2.*x)


def voice(duration, root, contour, seed):
    rng = np.random.default_rng(seed)
    t = np.arange(round(duration*SR))/SR
    u = t/duration
    # A slow, irregular bend followed by a breathy fall. Integrate frequency so
    # oscillators stay phase continuous through the changing harmonics.
    knots = np.array([0., .12, .29, .43, .59, .83, 1.])
    ratios = np.array(CONTOURS[contour])
    j = np.searchsorted(knots, u, side='right')-1
    f = ease((u-knots[j])/(knots[j+1]-knots[j]))
    pitch = root*(ratios[j]+(ratios[j+1]-ratios[j])*f)
    flutter = np.sin(TAU*(3.28*t+.12*np.sin(TAU*.77*t)))
    jitter = np.interp(t, np.arange(0., duration+.04, .04),
                       rng.normal(size=len(np.arange(0., duration+.04, .04))))
    pitch *= 1.+.009*flutter+.0035*jitter+.013*np.sin(4.7*t)
    phase = TAU*np.cumsum(pitch)/SR
    throat = np.sin(phase+.18*np.sin(.502*phase)) + .32*np.sin(.5*phase)
    # The call remains audible on phone speakers through two moving formants.
    vowel = np.sin(np.pi*u)**1.7
    for harmonic in range(2, 10):
        frequency = harmonic*pitch
        resonance = np.exp(-((frequency-(250.+185.*vowel))/121.)**2)
        upper = np.exp(-((frequency-(675.+156.*vowel))/175.)**2)
        throat += (.61*resonance+.16*upper+.13/harmonic)*np.sin(
            phase*harmonic+.35*harmonic+.34*np.sin(t*harmonic*1.32))
    note = TAU*np.cumsum(pitch*(2.012+.93*ease((u-.26)/.33)))/SR
    whistle = .40*np.sin(note+.58*flutter)*np.exp(-((u-.51)/.255)**2)
    # A short cloud of narrow-band air follows the tone, with no sharp attack.
    air = rng.normal(size=len(t))
    freqs = np.fft.rfftfreq(len(t), 1./SR)
    air = np.fft.irfft(np.fft.rfft(air)*np.exp(-((freqs-550.)/390.)**2), n=len(t))
    envelope = ease(u/.21)*ease((1.-u)/.41)*(.76+.24*vowel+.04*flutter)
    dry = np.tanh(.81*throat+whistle+.31*air)*envelope
    dry /= np.max(np.abs(dry))
    main = np.pad(dry, (0, int(2.7*SR)))
    stereo = stereo_reverb(main, send=.23, seconds=2.65, decay=.89)
    stereo += main[None,:]
    for channel, delay in enumerate((.29, .39)):
        start = int(SR*delay)
        stereo[channel, start:start+len(dry)] += .14*dry
    return stereo.astype('f')


def sing(bus, seconds):
    """Blend on the finished score, retaining the latter's full level between calls."""
    for index,(time, duration, root, level, kind) in enumerate(CALLS.get(seconds, ())):
        call = voice(duration, root, kind, 51+index)
        start = round(time*SR)
        segment = bus[:, start:start+call.shape[1]]
        t = np.arange(segment.shape[1])/SR
        duck = ease(t/.56)*ease((duration+.86-t)/1.77)
        segment *= (1.-.30*level*duck)
        segment += .40*level*call[:,:segment.shape[1]]
    bus *= min(1., .88/max(.001, np.max(np.abs(bus))))

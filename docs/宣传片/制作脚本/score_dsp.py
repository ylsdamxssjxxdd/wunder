"""Small offline orchestral/synth DSP toolkit (numpy only)."""
import numpy as np

SR = 48000
TAU = 2.0 * np.pi
rng = np.random.default_rng(20261212)


def hz(m):
    return 440.0 * 2.0 ** ((m - 69) / 12.0)


def add(bus, sig, t, pan=0.0, gain=1.0):
    i = int(round(t * SR))
    n = len(sig)
    if i < 0:
        sig = sig[-i:]
        n = len(sig)
        i = 0
    if i >= bus.shape[1] or n <= 0:
        return
    if i + n > bus.shape[1]:
        n = bus.shape[1] - i
        sig = sig[:n]
    g = np.pi * 0.25 * (pan + 1.0)
    gl, gr = np.cos(g) * gain, np.sin(g) * gain
    bus[0, i:i + n] += (sig * gl).astype(np.float32)
    bus[1, i:i + n] += (sig * gr).astype(np.float32)


def gate(n, dur, att=0.01, rel=0.3):
    g = np.ones(n, dtype=np.float64)
    a = min(int(att * SR), n)
    if a > 0:
        g[:a] = np.linspace(0.0, 1.0, a) ** 0.7
    off = min(int(dur * SR), n)
    r = min(int(rel * SR), n - off)
    if r > 0:
        g[off:off + r] = np.linspace(1.0, 0.0, r) ** 1.3
        g[off + r:] = 0.0
    elif off < n:
        g[off:] = 0.0
    return g


def _smooth_noise(n, k):
    x = rng.standard_normal(n)
    if k > 1:
        x = np.convolve(x, np.ones(k) / k, mode='same')
    return x


# ---------------------------------------------------------------- instruments
def piano(m, dur, vel=0.6):
    f = hz(m)
    n = int((dur + 1.7) * SR)
    t = np.arange(n) / SR
    out = np.zeros(n)
    B = 0.00035
    dec = 0.95 * (200.0 / f) ** 0.30
    for k in range(1, 11):
        fk = f * k * np.sqrt(1.0 + B * k * k)
        if fk > 15000:
            break
        amp = (1.0 / k ** 1.35) * np.exp(-t * dec * (0.72 + 0.075 * k))
        out += amp * np.sin(TAU * fk * t + 0.37 * k)
    hn = int(0.014 * SR)
    if hn > 0:
        out[:hn] += 0.10 * rng.standard_normal(hn) * np.exp(-np.arange(hn) / (0.004 * SR))
    out *= gate(n, dur, 0.004, 0.5)
    return out * vel * 0.31


def strings(m, dur, vel=0.5, bright=0.55, trem=0.0, att=0.22):
    f = hz(m)
    n = int((dur + 0.55) * SR)
    t = np.arange(n) / SR
    ph = TAU * f * t + 0.55 * np.sin(TAU * 5.1 * t)
    out = np.zeros(n)
    nh = max(3, min(15, int(8500 / f)))
    for k in range(1, nh + 1):
        amp = (1.0 / k ** 1.12) * np.exp(-k / (4.0 + 7.0 * bright))
        out += amp * np.sin(k * ph + 0.5 * k)
        out += 0.65 * amp * np.sin(k * ph * 1.0021 + 0.2 * k)
    out *= 0.42
    if trem > 0:
        out *= 1.0 + trem * 0.55 * np.sin(TAU * 9.5 * t)
    out *= gate(n, dur, att, 0.38)
    return out * vel * 0.29


def choir(m, dur, vel=0.5, att=0.55):
    f = hz(m)
    n = int((dur + 0.9) * SR)
    t = np.arange(n) / SR
    ph = TAU * f * t + 0.45 * np.sin(TAU * 4.4 * t)
    form = [(620.0, 1.0, 120.0), (1080.0, 0.55, 150.0), (2650.0, 0.22, 280.0), (3400.0, 0.10, 380.0)]
    out = np.zeros(n)
    for k in range(1, 27):
        fk = f * k
        if fk > 8500:
            break
        a = 0.025 / k
        for F, g, bw in form:
            a += g * np.exp(-((fk - F) / bw) ** 2)
        out += a * np.sin(k * ph + 0.42 * k)
    out += 0.05 * _smooth_noise(n, 10)
    out *= gate(n, dur, att, 0.65)
    return out * vel * 0.24


def pad(m, dur, vel=0.5, bright=0.6, att=0.35):
    f = hz(m)
    n = int((dur + 0.6) * SR)
    t = np.arange(n) / SR
    out = np.zeros(n)
    nh = max(3, min(12, int(6000 / f)))
    for k in range(1, nh + 1):
        amp = (1.0 / k ** 1.05) * np.exp(-k / (3.0 + 6.0 * bright))
        out += amp * np.sin(TAU * f * k * 1.001 * t + 0.2 * k)
        out += 0.8 * amp * np.sin(TAU * f * k * 0.999 * t + 0.8 * k)
    out *= 0.38
    out *= gate(n, dur, att, 0.45)
    return out * vel * 0.23


def brass(m, dur, vel=0.6, bright=0.6):
    f = hz(m)
    n = int((dur + 0.45) * SR)
    t = np.arange(n) / SR
    ph = TAU * f * t + 0.35 * np.sin(TAU * 4.8 * t)
    out = np.zeros(n)
    nh = max(4, min(13, int(6500 / f)))
    for k in range(1, nh + 1):
        out += (1.0 / k ** 0.95) * np.exp(-k / (5.0 + 6.0 * bright)) * np.sin(k * ph + 0.3 * k)
    out = np.tanh(out * 1.35)
    out *= gate(n, dur, 0.045, 0.30)
    return out * vel * 0.26


def sub(m, dur, vel=0.6):
    f = hz(m)
    n = int((dur + 0.25) * SR)
    t = np.arange(n) / SR
    out = np.sin(TAU * f * t) + 0.22 * np.sin(TAU * 2 * f * t + 0.5)
    out *= gate(n, dur, 0.012, 0.18)
    return out * vel * 0.23


def bass_pluck(m, dur, vel=0.5):
    f = hz(m)
    n = int((dur + 0.18) * SR)
    t = np.arange(n) / SR
    out = np.zeros(n)
    for k in range(1, 9):
        out += (1.0 / k ** 1.2) * np.exp(-t * (7.0 + 2.2 * k)) * np.sin(TAU * f * k * t + 0.3 * k)
    out = np.tanh(out * 1.5)
    out *= gate(n, dur, 0.004, 0.10)
    return out * vel * 0.22


def pluck(m, dur, vel=0.5, bright=1.0):
    f = hz(m)
    n = int((dur + 0.20) * SR)
    t = np.arange(n) / SR
    out = np.zeros(n)
    for k in range(1, 8):
        out += (1.0 / k ** 1.1) * np.exp(-t * (11.0 + k * 5.0) / max(0.4, bright)) * np.sin(TAU * f * k * t + 0.3 * k)
    out *= gate(n, dur, 0.002, 0.06)
    return out * vel * 0.33


def marimba(m, dur=0.5, vel=0.5):
    f = hz(m)
    n = int((dur + 0.45) * SR)
    t = np.arange(n) / SR
    out = np.zeros(n)
    for k, a, d in [(1, 1.0, 5.0), (3.9, 0.30, 9.0), (9.8, 0.10, 15.0)]:
        out += a * np.exp(-t * d) * np.sin(TAU * f * k * t)
    out *= gate(n, dur, 0.002, 0.12)
    return out * vel * 0.33


def bell(m, dur=2.0, vel=0.4):
    f = hz(m)
    n = int((dur + 0.5) * SR)
    t = np.arange(n) / SR
    out = np.zeros(n)
    for k, a, d in [(1, 1.0, 1.2), (2.76, 0.5, 2.0), (5.4, 0.25, 3.0), (8.9, 0.12, 4.5)]:
        out += a * np.exp(-t * d) * np.sin(TAU * f * k * t + 0.2 * k)
    out *= gate(n, dur, 0.003, 0.4)
    return out * vel * 0.14


# ------------------------------------------------------------------ percussion
def kick(vel=1.0, f0=46.0, f1=115.0, dec=0.32):
    n = int(0.65 * SR)
    t = np.arange(n) / SR
    f = f0 + (f1 - f0) * np.exp(-t / 0.035)
    ph = TAU * np.cumsum(f) / SR
    out = np.sin(ph) * np.exp(-t / dec)
    cn = int(0.009 * SR)
    out[:cn] += 0.4 * rng.standard_normal(cn) * np.exp(-np.arange(cn) / (0.0018 * SR))
    return np.tanh(out * 1.3) * vel * 0.37


def taiko(vel=1.0, f0=62.0):
    n = int(1.1 * SR)
    t = np.arange(n) / SR
    f = f0 + 55.0 * np.exp(-t / 0.09)
    body = np.sin(TAU * np.cumsum(f) / SR) * np.exp(-t / 0.42)
    skin = _smooth_noise(n, 24) * np.exp(-t / 0.12) * 0.55
    out = body + skin
    return np.tanh(out * 1.2) * vel * 0.34


def tom(vel=1.0, f0=110.0):
    n = int(0.7 * SR)
    t = np.arange(n) / SR
    f = f0 + 40.0 * np.exp(-t / 0.05)
    out = np.sin(TAU * np.cumsum(f) / SR) * np.exp(-t / 0.24)
    out += _smooth_noise(n, 16) * np.exp(-t / 0.06) * 0.25
    return out * vel * 0.32


def snare(vel=1.0, tight=1.0):
    n = int(0.55 * SR)
    t = np.arange(n) / SR
    noise = rng.standard_normal(n)
    noise = noise - _smooth_noise(n, 6) * 0.9
    out = noise * np.exp(-t / (0.16 / tight)) * 0.55
    out += 0.28 * np.sin(TAU * 185 * t) * np.exp(-t / 0.07)
    return out * vel * 0.34


def hat(vel=1.0, dec=0.045):
    n = int(0.20 * SR)
    t = np.arange(n) / SR
    noise = rng.standard_normal(n)
    noise = noise - _smooth_noise(n, 3) * 0.95
    out = noise * np.exp(-t / dec)
    return out * vel * 0.13


def crash(vel=1.0, dec=1.4):
    n = int((dec * 3.0) * SR)
    t = np.arange(n) / SR
    noise = rng.standard_normal(n)
    noise = noise - _smooth_noise(n, 4) * 0.9
    out = noise * np.exp(-t / dec)
    return out * vel * 0.18


def metal(vel=1.0, base=240.0, dur=1.4):
    n = int((dur + 0.3) * SR)
    t = np.arange(n) / SR
    out = np.zeros(n)
    ratios = [1.0, 1.73, 2.41, 3.19, 4.37, 5.83]
    for i, r in enumerate(ratios):
        out += (1.0 / (i + 1)) * np.sin(TAU * base * r * t + i) * np.exp(-t * (2.2 + i * 0.8))
    out += 0.25 * rng.standard_normal(n) * np.exp(-t / 0.02)
    out *= gate(n, dur, 0.002, 0.3)
    return out * vel * 0.17


def tick(vel=0.6, f=2400.0):
    n = int(0.06 * SR)
    t = np.arange(n) / SR
    out = np.sin(TAU * f * t) * np.exp(-t / 0.008)
    out[:int(0.004 * SR)] += 0.3 * rng.standard_normal(int(0.004 * SR))
    return out * vel * 0.10


def beep(m=84, dur=0.09, vel=0.5):
    f = hz(m)
    n = int((dur + 0.05) * SR)
    t = np.arange(n) / SR
    out = np.sin(TAU * f * t) + 0.3 * np.sin(TAU * f * 2.01 * t)
    out *= gate(n, dur, 0.004, 0.05)
    return out * vel * 0.09


# ------------------------------------------------------------------------ sfx
def heartbeat(vel=0.8):
    n = int(0.75 * SR)
    out = np.zeros(n)
    for dt, amp, f0 in [(0.0, 1.0, 54.0), (0.235, 0.72, 48.0)]:
        s = int(dt * SR)
        m = int(0.30 * SR)
        t = np.arange(m) / SR
        f = f0 + (f0 * 0.8) * np.exp(-t / 0.05)
        th = np.sin(TAU * np.cumsum(f) / SR) * np.exp(-t / 0.12)
        th += 0.10 * _smooth_noise(m, 30) * np.exp(-t / 0.04)
        out[s:s + m] += amp * th
    return out * vel * 0.55


def riser(dur=4.0, f0=70.0, f1=900.0, bright=1.0):
    n = int(dur * SR)
    t = np.arange(n) / SR
    u = t / dur
    f = f0 * (f1 / f0) ** u
    ph = TAU * np.cumsum(f) / SR
    tone = np.sin(ph) + 0.45 * np.sin(2 * ph) + 0.2 * np.sin(3 * ph)
    noise = rng.standard_normal(n)
    noise = noise - _smooth_noise(n, 5) * 0.85
    env = u ** 2.4
    out = (0.5 * tone + 0.55 * noise * (0.3 + u)) * env
    return out * 0.16 * bright


def reverse_swell(dur=2.0, bright=0.7):
    n = int(dur * SR)
    t = np.arange(n) / SR
    u = t / dur
    nz = _smooth_noise(n, 24)
    tone = 0.35 * np.sin(TAU * (110 + 220 * u) * t)
    out = (nz * 0.9 + tone) * (u ** 3.0)
    return out * 0.13 * bright


def whoosh(dur=1.2, up=True):
    n = int(dur * SR)
    t = np.arange(n) / SR
    u = t / dur
    nz = rng.standard_normal(n)
    nz = nz - _smooth_noise(n, 8) * 0.9
    if not up:
        u = 1.0 - u
    env = np.sin(np.pi * np.clip(u, 0, 1)) ** 1.5
    return nz * env * 0.22


def impact(vel=1.0, deep=True):
    n = int(3.2 * SR)
    out = np.zeros(n)
    t = np.arange(n) / SR
    if deep:
        f = 27.0 + 55.0 * np.exp(-t / 0.18)
        out += np.sin(TAU * np.cumsum(f) / SR) * np.exp(-t / 1.1) * 0.9
    out[:int(0.06 * SR)] += rng.standard_normal(int(0.06 * SR)) * np.exp(-np.arange(int(0.06 * SR)) / (0.012 * SR)) * 0.35
    out += _smooth_noise(n, 60) * np.exp(-t / 0.35) * 0.35
    out = np.tanh(out * 1.2)
    return out * vel * 0.55


# ----------------------------------------------------------------------- reverb
def make_ir(seconds=2.2, decay=0.8, seed=5):
    n = int(seconds * SR)
    t = np.arange(n) / SR
    r = np.random.default_rng(seed)
    x = r.standard_normal(n) * np.exp(-t / decay)
    X = np.fft.rfft(x)
    f = np.fft.rfftfreq(n, 1.0 / SR)
    X /= (1.0 + (f / 5000.0) ** 2) * (1.0 + (f / 14000.0) ** 4)
    x = np.fft.irfft(X, n)
    for tap, g in [(0.013, 0.45), (0.021, 0.38), (0.034, 0.32), (0.052, 0.26), (0.079, 0.2)]:
        i = int(tap * SR)
        if i < n:
            x[i] += g * r.standard_normal()
    x /= (np.max(np.abs(x)) + 1e-9)
    return x


def convolve(x, h, block=32768):
    n = len(x)
    m = len(h)
    nfft = 1
    while nfft < m + block:
        nfft <<= 1
    H = np.fft.rfft(h, nfft)
    out = np.zeros(n + m - 1, dtype=np.float64)
    for s in range(0, n, block):
        seg = x[s:s + block]
        if len(seg) < block:
            seg = np.pad(seg, (0, block - len(seg)))
        y = np.fft.irfft(np.fft.rfft(seg, nfft) * H, nfft)
        e = min(s + block + m - 1, len(out))
        out[s:e] += y[:e - s]
    return out[:n]


def stereo_reverb(x, send=0.3, seconds=2.2, decay=0.8):
    hL = make_ir(seconds, decay, 11)
    hR = make_ir(seconds, decay, 23)
    out = np.zeros((2, len(x)), dtype=np.float64)
    out[0] = convolve(x, hL)
    out[1] = convolve(x, hR)
    peak = np.max(np.abs(out)) + 1e-9
    return out * (send / peak)


# ---------------------------------------------------------------------- master
def block_rms(x, win=1024):
    n = len(x)
    pad = (-n) % win
    y = np.pad(x, (0, pad))
    r = np.sqrt(np.mean(y.reshape(-1, win) ** 2, axis=1) + 1e-12)
    return np.repeat(r, win)[:n]


def max_filter(c, win):
    n = len(c)
    pad = (-n) % win
    y = np.pad(c, (0, pad))
    b = y.reshape(-1, win).max(axis=1)
    b2 = b.copy()
    b2[:-1] = np.maximum(b[:-1], b[1:])
    b2[1:] = np.maximum(b2[1:], b[:-1])
    return np.repeat(b2, win)[:n]


def smooth_curve(c, win):
    if win <= 1:
        return c
    pad = np.pad(c, (win // 2, win // 2), mode='edge')
    cs = np.cumsum(np.insert(pad, 0, 0.0))
    out = (cs[win:] - cs[:-win]) / float(win)
    return out[:len(c)]


def master(mix, fade_in=0.4, fade_out=1.2, ceiling=0.94, thr_db=-12.0, ratio=1.25):
    # DC + rumble
    x = mix.astype(np.float64)
    for ch in range(2):
        s = x[ch]
        s -= s.mean()
        X = np.fft.rfft(s)
        f = np.fft.rfftfreq(len(s), 1.0 / SR)
        X *= (f ** 2) / (f ** 2 + 26.0 ** 2)
        X /= (1.0 + (f / 12500.0) ** 4)
        x[ch] = np.fft.irfft(X, len(s))
    # gentle glue compression
    env = np.zeros_like(x[0])
    for ch in range(2):
        env += block_rms(x[ch], 1024)
    env /= 2.0
    env = smooth_curve(env, 12)
    thr = 10 ** (thr_db / 20.0)
    gain = np.ones_like(env)
    over = env > thr
    gain[over] = (thr / env[over]) ** (1.0 - 1.0 / ratio)
    gain = smooth_curve(gain, 8)
    x *= gain
    # normalize to just below full scale, then look-ahead limit the transients
    peak = np.maximum(np.abs(x[0]), np.abs(x[1]))
    hold = max_filter(peak, 512)
    hold = smooth_curve(hold, 96)
    lim = np.minimum(1.0, (ceiling * 0.995) / np.maximum(hold, 1e-9))
    x *= lim
    x = np.clip(x, -ceiling, ceiling)
    # fades
    n = x.shape[1]
    a = int(fade_in * SR)
    if a > 0:
        x[:, :a] *= np.linspace(0, 1, a) ** 1.5
    b = int(fade_out * SR)
    if b > 0:
        x[:, -b:] *= np.linspace(1, 0, b) ** 1.5
    return x.astype(np.float32)

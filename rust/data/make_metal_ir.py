"""Computes ir/metal.bin, the response of a small sheet-metal canister.

Not a recording: everything here is calculated, so the file is part of the
program (Apache License 2.0). Three parts are added up:
  1. the air inside a closed box of 42 x 24 x 31 cm (all room modes),
  2. the bending modes of its six ribbed steel sheets,
  3. a loose lid that rattles: short metallic knocks at uneven intervals.

Needs Python with numpy:  python make_metal_ir.py [output file]
"""
import struct
import sys
from pathlib import Path

import numpy as np

SR = 48000
LENGTH = int(0.7 * SR)
BOX = np.array([0.42, 0.24, 0.31])  # width, height, depth in metres
SOUND_SPEED = 343.0
SOURCE = np.array([0.31, 0.37, 0.71])  # positions as fractions of the box
EARS = np.array([[0.29, 0.58, 0.43], [0.67, 0.55, 0.38]])

rng = np.random.default_rng(20261227)
t = np.arange(LENGTH) / SR


def ring(freqs, amps, rt60, start=0.0, delays=None):
    """Sum of decaying sines for two ears; amps has the shape (2, modes)."""
    out = np.zeros((2, LENGTH))
    first = int(start * SR)
    time = t[: LENGTH - first]
    for lo in range(0, len(freqs), 128):
        f, d = freqs[lo : lo + 128], rt60[lo : lo + 128]
        env = np.exp(-6.91 * time[None, :] / d[:, None])
        for ear in range(2):
            shift = 0.0 if delays is None else delays[ear, lo : lo + 128, None]
            phase = 2 * np.pi * f[:, None] * (time[None, :] - shift)
            out[ear, first:] += amps[ear, lo : lo + 128] @ (np.sin(phase) * env)
    return out


def level(x):
    return np.sqrt((x**2).sum() / 2)


def air():
    top = 9000.0
    counts = [int(2 * side * top / SOUND_SPEED) + 1 for side in BOX]
    n = np.stack(np.meshgrid(*[np.arange(c + 1) for c in counts], indexing="ij"), -1).reshape(-1, 3)[1:]
    f = SOUND_SPEED / 2 * np.sqrt(((n / BOX) ** 2).sum(1))
    n, f = n[f < top], f[f < top]
    weight = np.sqrt(2.0) ** (n > 0).sum(1)
    shape = lambda p: weight * np.cos(np.pi * n * p).prod(1)
    amps = np.stack([shape(SOURCE) * shape(ear) for ear in EARS]) / (1 + (f / 5000) ** 2)
    return ring(f, amps, 0.42 / (1 + (f / 2500) ** 0.9))


def sheets(top=11000.0):
    """Bending modes of six panels: f ~ (m/a)^2 + (n/b)^2, so the partials
    are inharmonic, which is what makes the sound metallic."""
    w, h, d = BOX
    freqs, amps, panel_gain = [], [], [1.0, 0.8, 0.9, 0.7, 1.0, 0.8]
    for (a, b), gain in zip([(h, d), (h, d), (w, d), (w, d), (w, h), (w, h)], panel_gain):
        stiffness = 6.5 * rng.uniform(0.85, 1.2)  # ribs make the thin sheet stiffer
        m, n = np.meshgrid(np.arange(1, 60), np.arange(1, 60), indexing="ij")
        f = (stiffness * ((m / a) ** 2 + (n / b) ** 2)).ravel()
        f = f * rng.uniform(0.985, 1.015, f.shape)
        f = f[(f > 230) & (f < top)]
        strength = gain * np.exp(rng.normal(0, 0.55, f.shape))
        side = rng.uniform(0.45, 1.0, (2, len(f))) * rng.choice([-1, 1], (2, len(f)))
        freqs.append(f)
        amps.append(strength * side)
    f, amps = np.concatenate(freqs), np.concatenate(amps, 1)
    amps = amps * (f / 1000) ** 0.25 / (1 + (f / 6500) ** 4)
    rt60 = 0.62 / (1 + (f / 3000) ** 1.1) * np.exp(rng.normal(0, 0.18, f.shape))
    return f, amps, rt60


def lid(f, amps, rt60):
    """The lid knocks against the can, faster and faster and quieter."""
    out = np.zeros((2, LENGTH))
    keep = f > 1300
    now, gap, gain = 0.011, 0.031, 1.0
    while now < 0.3:
        flip = rng.choice([-1, 1], keep.sum()) * rng.uniform(0.3, 1.0, keep.sum())
        pan = rng.uniform(0.6, 1.0, (2, 1))
        out += gain * ring(f[keep], amps[:, keep] * flip * pan, 0.22 * rt60[keep], now)
        now += gap * rng.uniform(0.75, 1.25)
        gap *= 0.9
        gain *= 0.74
    return out


def tame(x, limit_db=11.0):
    """No single partial may stick out so far that it howls."""
    n = 4 * LENGTH
    spec = np.fft.rfft(x, n)
    f = np.fft.rfftfreq(n, 1 / SR)
    power = (np.abs(spec) ** 2).sum(0)
    total = np.concatenate([[0], np.cumsum(power)])
    lo, hi = np.searchsorted(f, f * 2 ** (-1 / 6)), np.searchsorted(f, f * 2 ** (1 / 6)) + 1
    mean = (total[np.minimum(hi, len(power))] - total[lo]) / np.maximum(np.minimum(hi, len(power)) - lo, 1)
    over = 10 * np.log10(np.maximum(power, 1e-30) / np.maximum(mean, 1e-30)) - limit_db
    gain = 10 ** (-np.maximum(over, 0) / 20)
    low_cut = f**2 / (f**2 + 230.0**2)  # a small can has no bass
    return np.fft.irfft(spec * gain * low_cut, n)[:, :LENGTH]


def main():
    f, amps, rt60 = sheets()
    parts = [(air(), 1.0), (ring(f, amps, rt60), 1.0), (lid(f, amps, rt60), 0.45)]
    x = tame(sum(gain * part / level(part) for part, gain in parts))
    x *= np.sqrt((x**2).sum() / 2) / np.sqrt((x**2).sum(1, keepdims=True))  # both ears equally loud
    fade = int(0.1 * SR)
    x[:, -fade:] *= 0.5 + 0.5 * np.cos(np.pi * np.arange(fade) / fade)
    x *= 0.8 / np.abs(x).max()
    target = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent / "ir" / "metal.bin"
    target.write_bytes(struct.pack("<II", 2, LENGTH) + x.astype("<f4").tobytes())
    print(target.name, LENGTH / SR, "s,", target.stat().st_size, "bytes")


if __name__ == "__main__":
    main()

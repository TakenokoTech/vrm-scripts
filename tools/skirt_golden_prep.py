"""Convert the reference loop dump and the golden skirt_pos into files the Rust diagnostic test reads.

    python tools/skirt_golden_prep.py loops.npz skirt-pos.npy <out_dir>
"""
import json
import sys

import numpy as np

loops, pos, out = sys.argv[1:4]
z = np.load(loops)
json.dump({k: z[k].tolist() for k in ("ys", "smoothed", "raw")}, open(f"{out}/loops.json", "w"))
np.load(pos).astype("<f4").tofile(f"{out}/skirt-pos.bin")

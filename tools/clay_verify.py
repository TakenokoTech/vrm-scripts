#!/usr/bin/env python3 -I
"""Independent check of clay .pb against the source JSON (CLAY-PROTOBUF-SPEC.md §6).
Own protobuf decoder (no protobuf lib, does not use the Rust code); source JSON is read mass by mass.

  clay_verify.py file  <src.json>  <out.pb>
  clay_verify.py entry <src.jsonl> <pb-dir>     # every line vs <seq>.pb
Exit 0 = all match."""
import json, sys
from array import array

TOL = 2e-3
CH = 1 << 26


class Src:
    """incremental JSON value reader: one value at a time, buffer grows only to the largest value."""
    def __init__(s, path):
        s.f = open(path, encoding="utf-8"); s.buf = ""; s.i = 0; s.eof = False; s.dec = json.JSONDecoder()

    def more(s):
        d = s.f.read(CH)
        if not d: s.eof = True; return False
        s.buf = s.buf[s.i:] + d; s.i = 0; return True

    def ws(s):
        while True:
            while s.i < len(s.buf) and s.buf[s.i] in " \t\r\n": s.i += 1
            if s.i < len(s.buf): return s.buf[s.i]
            if not s.more(): return None

    def take(s, c):
        if s.ws() != c: raise ValueError(f"expected {c!r} got {s.ws()!r}")
        s.i += 1

    def value(s):
        s.ws()
        while True:
            try:
                v, e = s.dec.raw_decode(s.buf, s.i)
                if e < len(s.buf) or s.eof or isinstance(v, (dict, list, str)):
                    s.i = e; return v
            except json.JSONDecodeError:
                if s.eof: raise
            if not s.more(): s.eof = True

    def object_items(s, stream_key="masses"):
        """yield (key, value); for stream_key yield (key, <generator of elements>)."""
        s.take("{")
        if s.ws() == "}": s.i += 1; return
        while True:
            k = s.value(); s.take(":")
            if k == stream_key and s.ws() == "[":
                yield k, s.elements()
            else:
                yield k, s.value()
            c = s.ws(); s.i += 1
            if c == "}": return
            if c != ",": raise ValueError("bad object")

    def elements(s):
        s.take("[")
        if s.ws() == "]": s.i += 1; return
        while True:
            yield s.value()
            c = s.ws(); s.i += 1
            if c == "]": return
            if c != ",": raise ValueError("bad array")


# ---- protobuf reader ----
def varint(b, p):
    v = sh = 0
    while True:
        c = b[p]; p += 1; v |= (c & 0x7f) << sh; sh += 7
        if c < 0x80: return v, p


def fields(b):
    p, n = 0, len(b)
    while p < n:
        t, p = varint(b, p); f, wt = t >> 3, t & 7
        if wt == 0: v, p = varint(b, p)
        elif wt == 2:
            l, p = varint(b, p); v = b[p:p + l]; p += l
        elif wt == 5: v = b[p:p + 4]; p += 4
        elif wt == 1: v = b[p:p + 8]; p += 8
        else: raise ValueError(f"wire type {wt}")
        yield f, wt, v


def pf(v):
    a = array("f"); a.frombytes(bytes(v)); return a  # host is little-endian (asserted below)


def pu(v):
    out = []; p = 0; b = bytes(v)
    if all(c < 0x80 for c in b): return list(b)
    while p < len(b):
        x, p = varint(b, p); out.append(x)
    return out


def dec_mass(b):
    m = {"name": "", "color": "", "pink": None, "solids": [], "mesh": None, "knot_group": []}
    for f, wt, v in fields(b):
        if f == 1: m["name"] = bytes(v).decode()
        elif f == 2: m["color"] = bytes(v).decode()
        elif f == 3:
            p = {"bands": [], "share": 0.0}
            for g, _, x in fields(v):
                if g == 1:
                    lo = hi = 0.0
                    for h, _, y in fields(x):
                        if h == 1: lo = pf(y)[0]
                        if h == 2: hi = pf(y)[0]
                    p["bands"].append([lo, hi])
                if g == 2: p["share"] = pf(x)[0]
            m["pink"] = p
        elif f == 4:
            s = {"type": "", "label": "", "center": [], "radii": [], "from": [], "to": [], "radius": 0.0, "points": []}
            for g, _, x in fields(v):
                if g == 1: s["type"] = bytes(x).decode()
                elif g == 2: s["label"] = bytes(x).decode()
                elif g in (3, 4, 5, 6, 8): s[{3: "center", 4: "radii", 5: "from", 6: "to", 8: "points"}[g]] = pf(x)
                elif g == 7: s["radius"] = pf(x)[0]
            m["solids"].append(s)
        elif f == 5:
            me = {"verts": array("f"), "faces": []}
            for g, _, x in fields(v):
                if g == 1: me["verts"] = pf(x)
                if g == 2: me["faces"] = pu(x)
            m["mesh"] = me
        elif f == 6: m["knot_group"] = pu(v)
    return m


def pb_masses(path, field):
    b = open(path, "rb").read()   # per-file read; a mass is decoded and dropped immediately
    meta = {"note": "", "seq": None, "time": "", "form": "", "step": "", "reason": "", "backfilled": False, "at": False, "has_form": False}
    masses = []
    for f, wt, v in fields(b):
        if f == field and wt == 2: masses.append(v)
        elif field == 1 and f == 2: meta["note"] = bytes(v).decode()
        elif field == 6:
            k = {1: "seq", 2: "time", 3: "form", 4: "step", 5: "reason", 7: "backfilled", 8: "at", 9: "has_form"}.get(f)
            if k: meta[k] = bytes(v).decode() if wt == 2 else (v if k == "seq" else bool(v))
    return masses, meta


# ---- comparison ----
def flat(x):
    if isinstance(x, (list, tuple, array)):
        for y in x: yield from flat(y)
    elif x is not None: yield x


def fcmp(path, a, b, errs, exact=False):
    a, b = list(flat(a)), list(flat(b))
    if len(a) != len(b): errs.append(f"{path}: length {len(a)} != {len(b)}"); return
    for i, (x, y) in enumerate(zip(a, b)):
        if (x != y) if exact else (abs(x - y) > TOL):
            errs.append(f"{path}[{i}]: {x} vs {y}"); return


def cmp_mass(i, j, p, errs):
    t = f"mass[{i}]({j.get('name')})"
    if (j.get("name") or "") != p["name"]: errs.append(f"{t}.name")
    if (j.get("color") or "") != p["color"]: errs.append(f"{t}.color")
    jp = j.get("pink")
    if bool(jp) != bool(p["pink"]): errs.append(f"{t}.pink presence")
    elif jp:
        fcmp(t + ".pink.bands", jp.get("bands"), p["pink"]["bands"], errs)
        fcmp(t + ".pink.share", [jp.get("share", 0)], [p["pink"]["share"]], errs)
    js = j.get("solids") or []
    if len(js) != len(p["solids"]): errs.append(f"{t}.solids count"); return
    for k, (a, b) in enumerate(zip(js, p["solids"])):
        for key in ("type", "label"):
            if (a.get(key) or "") != b[key]: errs.append(f"{t}.solids[{k}].{key}")
        for key in ("center", "radii", "from", "to", "points"):
            fcmp(f"{t}.solids[{k}].{key}", a.get(key), b[key], errs)
        fcmp(f"{t}.solids[{k}].radius", [a.get("radius", 0) or 0], [b["radius"]], errs)
    jm = j.get("mesh"); pm = p["mesh"]
    jm_empty = not jm or not (jm.get("verts") or jm.get("faces"))
    pm_empty = pm is None or not (len(pm["verts"]) or len(pm["faces"]))
    if jm_empty != pm_empty: errs.append(f"{t}.mesh presence")
    elif not jm_empty:
        fcmp(t + ".mesh.verts", jm.get("verts"), pm["verts"], errs)
        fcmp(t + ".mesh.faces", jm.get("faces"), pm["faces"], errs, exact=True)
    fcmp(t + ".knot_group", j.get("knot_group"), p["knot_group"], errs, exact=True)


def verify_masses(jm_iter, pb_list, errs):
    n = 0
    for i, jm in enumerate(jm_iter):
        if i >= len(pb_list): errs.append("pb has fewer masses"); return
        cmp_mass(i, jm, dec_mass(pb_list[i]), errs); n += 1
        if errs: return
    if n != len(pb_list): errs.append(f"mass count json={n} pb={len(pb_list)}")


def verify_object(src, pb, field, errs, extra):
    masses, meta = pb_masses(pb, field)
    seen = set()
    for k, v in src.object_items():
        seen.add(k)
        if k == "masses":
            verify_masses(v, masses, errs) if not isinstance(v, list) else verify_masses(iter(v), masses, errs)
        else:
            extra(k, v, meta, errs)
        if errs: return meta
    if "masses" not in seen and masses: errs.append("pb has masses, json has none")
    return meta


def main():
    assert sys.byteorder == "little"
    mode, a, b = sys.argv[1:4]
    bad = 0
    if mode == "file":
        errs = []
        def extra(k, v, meta, errs):
            if k == "_note" and (v or "") != meta["note"]: errs.append("_note")
        verify_object(Src(a), b, 1, errs, extra)
        print(("NG " + "; ".join(errs[:5])) if errs else f"OK {a}"); bad += bool(errs)
    else:
        src = Src(a)
        while src.ws():
            errs = []
            ok = verify_entry_line(src, b, errs)
            print(("NG " + "; ".join(errs[:5])) if errs else f"OK seq {ok}"); bad += bool(errs)
    sys.exit(1 if bad else 0)


def verify_entry_line(src, pbdir, errs):
    """Reads one jsonl object. Because masses may precede seq, masses are buffered per element
    until seq is known only when needed; with seq first (current) they stream."""
    import os
    items = src.object_items(); pending = []; meta_j = {}; pbm = None; i = 0; seq = None
    for k, v in items:
        if k == "masses":
            for jm in v:
                if seq is None: pending.append(jm)
                else: errs_cmp(i, jm, pbm, errs); i += 1
        else:
            meta_j[k] = v
            if k == "seq":
                seq = v; pbm, meta_p = pb_masses(os.path.join(pbdir, f"{seq}.pb"), 6)
                for jm in pending: errs_cmp(i, jm, pbm, errs); i += 1
                pending = []
    if seq is None: errs.append("no seq"); return None
    if pending:  # seq arrived after masses (old style): compare buffered ones now
        pbm, meta_p = pb_masses(os.path.join(pbdir, f"{seq}.pb"), 6)
        for jm in pending: errs_cmp(i, jm, pbm, errs); i += 1
    pbm, meta_p = pb_masses(os.path.join(pbdir, f"{seq}.pb"), 6)
    if i != len(pbm): errs.append(f"seq {seq}: mass count json={i} pb={len(pbm)}")
    tk = "at" if "at" in meta_j else "time"
    if meta_p["at"] != (tk == "at"): errs.append(f"seq {seq}: at/time key style")
    if (meta_j.get(tk) or "") != meta_p["time"]: errs.append(f"seq {seq}: time")
    if ("form" in meta_j) != meta_p["has_form"]: errs.append(f"seq {seq}: form presence")
    for k in ("form", "step", "reason"):
        if (meta_j.get(k) or "") != meta_p[k]: errs.append(f"seq {seq}: {k}")
    if bool(meta_j.get("backfilled")) != meta_p["backfilled"]: errs.append(f"seq {seq}: backfilled")
    return seq


def errs_cmp(i, jm, pbm, errs):
    if errs: return  # keep consuming the line, report only the first mismatch
    if i >= len(pbm): errs.append(f"pb has fewer masses ({i})"); return
    cmp_mass(i, jm, dec_mass(pbm[i]), errs)


if __name__ == "__main__":
    main()

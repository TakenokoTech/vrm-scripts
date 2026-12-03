//! Clay / mesh data: JSON <-> protobuf (hand-written wire codec, no external crates).
//! Spec: CLAY-PROTOBUF-SPEC.md. All JSON reading is streaming (pull parser over BufRead);
//! at most one Mass is held in memory at a time.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

pub type Res<T> = Result<T, String>;

fn io<T>(r: std::io::Result<T>) -> Res<T> {
    r.map_err(|e| e.to_string())
}

// ───────────────────────── streaming JSON pull parser ─────────────────────────

pub struct JsonR<R: BufRead> {
    r: R,
    scratch: Vec<u8>,
    /// keys that were skipped, as "context.key"
    pub unknown: BTreeSet<String>,
}

impl<R: BufRead> JsonR<R> {
    pub fn new(r: R) -> Self {
        Self { r, scratch: Vec::new(), unknown: BTreeSet::new() }
    }
    fn peek(&mut self) -> Res<Option<u8>> {
        loop {
            match self.r.fill_buf() {
                Ok(b) => return Ok(b.first().copied()),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
    }
    fn bump(&mut self) {
        self.r.consume(1)
    }
    /// skip whitespace, return next byte (None at EOF)
    pub fn ws(&mut self) -> Res<Option<u8>> {
        loop {
            match self.peek()? {
                Some(c) if c.is_ascii_whitespace() => self.bump(),
                o => return Ok(o),
            }
        }
    }
    fn expect(&mut self, c: u8) -> Res<()> {
        match self.ws()? {
            Some(x) if x == c => {
                self.bump();
                Ok(())
            }
            o => Err(format!("JSON: expected '{}', got {:?}", c as char, o.map(|x| x as char))),
        }
    }
    fn lit(&mut self, s: &str) -> Res<()> {
        self.ws()?;
        for b in s.bytes() {
            if self.peek()? != Some(b) {
                return Err(format!("JSON: expected literal {s}"));
            }
            self.bump();
        }
        Ok(())
    }
    /// consumes `null` if it is next
    pub fn null(&mut self) -> Res<bool> {
        if self.ws()? == Some(b'n') {
            self.lit("null")?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn hex4(&mut self) -> Res<u32> {
        let mut v = 0u32;
        for _ in 0..4 {
            let c = self.peek()?.ok_or("JSON: EOF in \\u")?;
            self.bump();
            v = v * 16 + (c as char).to_digit(16).ok_or("JSON: bad \\u escape")?;
        }
        Ok(v)
    }
    pub fn string(&mut self) -> Res<String> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            let c = self.peek()?.ok_or("JSON: EOF in string")?;
            self.bump();
            match c {
                b'"' => break,
                b'\\' => {
                    let e = self.peek()?.ok_or("JSON: EOF in escape")?;
                    self.bump();
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xD800..0xDC00).contains(&u) {
                                if self.peek()? != Some(b'\\') {
                                    return Err("JSON: lone surrogate".into());
                                }
                                self.bump();
                                if self.peek()? != Some(b'u') {
                                    return Err("JSON: lone surrogate".into());
                                }
                                self.bump();
                                let lo = self.hex4()?;
                                u = 0x10000 + ((u - 0xD800) << 10) + (lo.wrapping_sub(0xDC00) & 0x3FF);
                            }
                            char::from_u32(u).ok_or("JSON: bad code point")?
                        }
                        _ => return Err("JSON: bad escape".into()),
                    };
                    let mut b = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
                }
                _ => out.push(c),
            }
        }
        String::from_utf8(out).map_err(|e| e.to_string())
    }
    fn num_tok(&mut self) -> Res<()> {
        self.ws()?;
        self.scratch.clear();
        while let Some(c) = self.peek()? {
            if matches!(c, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') {
                self.scratch.push(c);
                self.bump();
            } else {
                break;
            }
        }
        if self.scratch.is_empty() {
            return Err("JSON: expected number".into());
        }
        Ok(())
    }
    pub fn f32(&mut self) -> Res<f32> {
        self.num_tok()?;
        let s = std::str::from_utf8(&self.scratch).unwrap();
        let v: f32 = s.parse().map_err(|_| format!("JSON: bad number '{s}'"))?;
        if v.is_finite() { Ok(v) } else { Err(format!("number out of f32 range: {s}")) }
    }
    pub fn i64(&mut self) -> Res<i64> {
        self.num_tok()?;
        let s = std::str::from_utf8(&self.scratch).unwrap();
        if let Ok(v) = s.parse::<i64>() {
            return Ok(v);
        }
        match s.parse::<f64>() {
            Ok(f) if f.fract() == 0.0 && f.abs() < 9e15 => Ok(f as i64),
            _ => Err(format!("expected integer, got '{s}'")),
        }
    }
    pub fn u32(&mut self) -> Res<u32> {
        let v = self.i64()?;
        u32::try_from(v).map_err(|_| format!("integer out of u32 range: {v}"))
    }
    pub fn boolean(&mut self) -> Res<bool> {
        match self.ws()? {
            Some(b't') => self.lit("true").map(|_| true),
            Some(b'f') => self.lit("false").map(|_| false),
            Some(b'n') => self.lit("null").map(|_| false),
            _ => Err("JSON: expected bool".into()),
        }
    }
    pub fn object(&mut self, mut f: impl FnMut(&mut Self, &str) -> Res<()>) -> Res<()> {
        self.expect(b'{')?;
        if self.ws()? == Some(b'}') {
            self.bump();
            return Ok(());
        }
        loop {
            let k = self.string()?;
            self.expect(b':')?;
            f(self, &k)?;
            match self.ws()? {
                Some(b',') => self.bump(),
                Some(b'}') => {
                    self.bump();
                    return Ok(());
                }
                _ => return Err("JSON: expected ',' or '}'".into()),
            }
        }
    }
    pub fn array(&mut self, mut f: impl FnMut(&mut Self) -> Res<()>) -> Res<()> {
        self.expect(b'[')?;
        if self.ws()? == Some(b']') {
            self.bump();
            return Ok(());
        }
        loop {
            f(self)?;
            match self.ws()? {
                Some(b',') => self.bump(),
                Some(b']') => {
                    self.bump();
                    return Ok(());
                }
                _ => return Err("JSON: expected ',' or ']'".into()),
            }
        }
    }
    pub fn skip(&mut self) -> Res<()> {
        match self.ws()? {
            Some(b'"') => self.string().map(|_| ()),
            Some(b'{') => self.object(|j, _| j.skip()),
            Some(b'[') => self.array(|j| j.skip()),
            Some(b't') => self.lit("true"),
            Some(b'f') => self.lit("false"),
            Some(b'n') => self.lit("null"),
            Some(_) => self.num_tok(),
            None => Err("JSON: unexpected EOF".into()),
        }
    }
    /// numbers of an arbitrarily nested array, flattened. `null` = empty.
    pub fn flat_f32(&mut self, out: &mut Vec<f32>) -> Res<()> {
        match self.ws()? {
            Some(b'[') => self.array(|j| j.flat_f32(out)),
            Some(b'n') => self.lit("null"),
            _ => {
                out.push(self.f32()?);
                Ok(())
            }
        }
    }
    pub fn flat_u32(&mut self, out: &mut Vec<u32>) -> Res<()> {
        match self.ws()? {
            Some(b'[') => self.array(|j| j.flat_u32(out)),
            Some(b'n') => self.lit("null"),
            _ => {
                out.push(self.u32()?);
                Ok(())
            }
        }
    }
    fn unk(&mut self, ctx: &str, k: &str) -> Res<()> {
        self.unknown.insert(format!("{ctx}.{k}"));
        self.skip()
    }
    fn opt_string(&mut self) -> Res<String> {
        if self.null()? { Ok(String::new()) } else { self.string() }
    }
}

// ───────────────────────── data model ─────────────────────────

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Solid {
    pub ty: String,
    pub label: String,
    pub center: Vec<f32>,
    pub radii: Vec<f32>,
    pub from: Vec<f32>,
    pub to: Vec<f32>,
    pub radius: f32,
    pub points: Vec<f32>,
}
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Pink {
    /// flattened [lo, hi, lo, hi, ...]
    pub bands: Vec<f32>,
    pub share: f32,
}
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Mesh {
    pub verts: Vec<f32>,
    pub faces: Vec<u32>,
}
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Mass {
    pub name: String,
    pub color: String,
    pub pink: Option<Pink>,
    pub solids: Vec<Solid>,
    pub mesh: Option<Mesh>,
    pub knot_group: Vec<u32>,
}

fn read_solid<R: BufRead>(j: &mut JsonR<R>) -> Res<Solid> {
    let mut s = Solid::default();
    j.object(|j, k| {
        match k {
            "type" => s.ty = j.opt_string()?,
            "label" => s.label = j.opt_string()?,
            "center" => j.flat_f32(&mut s.center)?,
            "radii" => j.flat_f32(&mut s.radii)?,
            "from" => j.flat_f32(&mut s.from)?,
            "to" => j.flat_f32(&mut s.to)?,
            "radius" => {
                if !j.null()? {
                    s.radius = j.f32()?
                }
            }
            "points" => j.flat_f32(&mut s.points)?,
            _ => j.unk("solid", k)?,
        }
        Ok(())
    })?;
    Ok(s)
}

fn read_mass<R: BufRead>(j: &mut JsonR<R>) -> Res<Mass> {
    let mut m = Mass::default();
    j.object(|j, k| {
        match k {
            "name" => m.name = j.opt_string()?,
            "color" => m.color = j.opt_string()?,
            "pink" => {
                if !j.null()? {
                    let mut p = Pink::default();
                    j.object(|j, k| {
                        match k {
                            "bands" => j.flat_f32(&mut p.bands)?,
                            "share" => {
                                if !j.null()? {
                                    p.share = j.f32()?
                                }
                            }
                            _ => j.unk("pink", k)?,
                        }
                        Ok(())
                    })?;
                    if p.bands.len() % 2 != 0 {
                        return Err("pink.bands: odd number of values".into());
                    }
                    m.pink = Some(p);
                }
            }
            "solids" => {
                if !j.null()? {
                    j.array(|j| {
                        m.solids.push(read_solid(j)?);
                        Ok(())
                    })?
                }
            }
            "mesh" => {
                if !j.null()? {
                    let mut me = Mesh::default();
                    j.object(|j, k| {
                        match k {
                            "verts" => j.flat_f32(&mut me.verts)?,
                            "faces" => j.flat_u32(&mut me.faces)?,
                            _ => j.unk("mesh", k)?,
                        }
                        Ok(())
                    })?;
                    if me.verts.len() % 3 != 0 || me.faces.len() % 3 != 0 {
                        return Err("mesh: verts/faces not a multiple of 3".into());
                    }
                    m.mesh = Some(me);
                }
            }
            "knot_group" => j.flat_u32(&mut m.knot_group)?,
            _ => j.unk("mass", k)?,
        }
        Ok(())
    })?;
    Ok(m)
}

// ───────────────────────── protobuf encoding ─────────────────────────

fn varint(b: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        b.push(v as u8 | 0x80);
        v >>= 7;
    }
    b.push(v as u8);
}
fn varint_len(v: u64) -> usize {
    (64 - (v | 1).leading_zeros() as usize).div_ceil(7)
}
fn tag(b: &mut Vec<u8>, field: u32, wt: u32) {
    varint(b, ((field << 3) | wt) as u64)
}
fn put_str(b: &mut Vec<u8>, field: u32, s: &str) {
    if !s.is_empty() {
        put_len(b, field, s.as_bytes());
    }
}
fn put_len(b: &mut Vec<u8>, field: u32, body: &[u8]) {
    tag(b, field, 2);
    varint(b, body.len() as u64);
    b.extend_from_slice(body);
}
fn put_f32(b: &mut Vec<u8>, field: u32, v: f32) {
    if v != 0.0 {
        tag(b, field, 5);
        b.extend_from_slice(&v.to_le_bytes());
    }
}
fn put_pf32(b: &mut Vec<u8>, field: u32, v: &[f32]) {
    if !v.is_empty() {
        tag(b, field, 2);
        varint(b, v.len() as u64 * 4);
        for x in v {
            b.extend_from_slice(&x.to_le_bytes());
        }
    }
}
fn enc_solid(s: &Solid) -> Vec<u8> {
    let mut b = Vec::new();
    put_str(&mut b, 1, &s.ty);
    put_str(&mut b, 2, &s.label);
    put_pf32(&mut b, 3, &s.center);
    put_pf32(&mut b, 4, &s.radii);
    put_pf32(&mut b, 5, &s.from);
    put_pf32(&mut b, 6, &s.to);
    put_f32(&mut b, 7, s.radius);
    put_pf32(&mut b, 8, &s.points);
    b
}
fn enc_pink(p: &Pink) -> Vec<u8> {
    let mut b = Vec::new();
    for band in p.bands.chunks(2) {
        let mut bb = Vec::new();
        put_f32(&mut bb, 1, band[0]);
        put_f32(&mut bb, 2, band[1]);
        put_len(&mut b, 1, &bb);
    }
    put_f32(&mut b, 2, p.share);
    b
}
fn faces_bytes(f: &[u32]) -> usize {
    f.iter().map(|&x| varint_len(x as u64)).sum()
}
fn field_len(field: u32, body: usize) -> usize {
    varint_len(((field << 3) | 2) as u64) + varint_len(body as u64) + body
}

/// Streams `Mass` as a length-delimited field `field` (bulk arrays are never duplicated in memory).
pub fn write_mass<W: Write>(w: &mut W, field: u32, m: &Mass) -> Res<()> {
    let mut head = Vec::new();
    put_str(&mut head, 1, &m.name);
    put_str(&mut head, 2, &m.color);
    if let Some(p) = &m.pink {
        put_len(&mut head, 3, &enc_pink(p));
    }
    for s in &m.solids {
        put_len(&mut head, 4, &enc_solid(s));
    }
    let (mut vl, mut fl, mut mbl) = (0, 0, 0);
    if let Some(me) = &m.mesh {
        vl = me.verts.len() * 4;
        fl = faces_bytes(&me.faces);
        if vl > 0 {
            mbl += field_len(1, vl);
        }
        if fl > 0 {
            mbl += field_len(2, fl);
        }
    }
    let kl = faces_bytes(&m.knot_group);
    let mut total = head.len();
    if m.mesh.is_some() {
        total += field_len(5, mbl);
    }
    if kl > 0 {
        total += field_len(6, kl);
    }
    let mut h = Vec::new();
    tag(&mut h, field, 2);
    varint(&mut h, total as u64);
    io(w.write_all(&h))?;
    io(w.write_all(&head))?;
    if let Some(me) = &m.mesh {
        let mut h = Vec::new();
        tag(&mut h, 5, 2);
        varint(&mut h, mbl as u64);
        if vl > 0 {
            tag(&mut h, 1, 2);
            varint(&mut h, vl as u64);
        }
        io(w.write_all(&h))?;
        let mut buf = Vec::with_capacity(1 << 16);
        for ch in me.verts.chunks(1 << 14) {
            buf.clear();
            for x in ch {
                buf.extend_from_slice(&x.to_le_bytes());
            }
            io(w.write_all(&buf))?;
        }
        if fl > 0 {
            let mut h = Vec::new();
            tag(&mut h, 2, 2);
            varint(&mut h, fl as u64);
            io(w.write_all(&h))?;
            for ch in me.faces.chunks(1 << 14) {
                buf.clear();
                for &x in ch {
                    varint(&mut buf, x as u64);
                }
                io(w.write_all(&buf))?;
            }
        }
    }
    if kl > 0 {
        let mut h = Vec::new();
        tag(&mut h, 6, 2);
        varint(&mut h, kl as u64);
        for &x in &m.knot_group {
            varint(&mut h, x as u64);
        }
        io(w.write_all(&h))?;
    }
    Ok(())
}

// ───────────────────────── protobuf decoding ─────────────────────────

enum V<'a> {
    Var(u64),
    Fix32(u32),
    Len(&'a [u8]),
}
struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Rd<'a> {
    fn varint(&mut self) -> Res<u64> {
        let mut v = 0u64;
        for sh in (0..70).step_by(7) {
            let c = *self.b.get(self.p).ok_or("pb: truncated varint")?;
            self.p += 1;
            v |= ((c & 0x7f) as u64) << sh;
            if c < 0x80 {
                return Ok(v);
            }
        }
        Err("pb: varint too long".into())
    }
    fn field(&mut self) -> Res<Option<(u32, V<'a>)>> {
        if self.p >= self.b.len() {
            return Ok(None);
        }
        let t = self.varint()?;
        let (f, wt) = ((t >> 3) as u32, t & 7);
        let v = match wt {
            0 => V::Var(self.varint()?),
            1 => {
                self.p += 8;
                if self.p > self.b.len() {
                    return Err("pb: truncated".into());
                }
                return self.field();
            }
            2 => {
                let n = self.varint()? as usize;
                let e = self.p.checked_add(n).filter(|&e| e <= self.b.len()).ok_or("pb: truncated field")?;
                let s = &self.b[self.p..e];
                self.p = e;
                V::Len(s)
            }
            5 => {
                let s = self.b.get(self.p..self.p + 4).ok_or("pb: truncated")?;
                self.p += 4;
                V::Fix32(u32::from_le_bytes(s.try_into().unwrap()))
            }
            _ => return Err(format!("pb: unsupported wire type {wt}")),
        };
        Ok(Some((f, v)))
    }
}
fn s_of(v: V) -> Res<String> {
    match v {
        V::Len(b) => String::from_utf8(b.to_vec()).map_err(|e| e.to_string()),
        _ => Err("pb: expected string".into()),
    }
}
fn pf32(v: V, out: &mut Vec<f32>) -> Res<()> {
    match v {
        V::Len(b) => out.extend(b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap()))),
        V::Fix32(x) => out.push(f32::from_bits(x)),
        _ => return Err("pb: expected float".into()),
    }
    Ok(())
}
fn pu32(v: V, out: &mut Vec<u32>) -> Res<()> {
    match v {
        V::Len(b) => {
            let mut r = Rd { b, p: 0 };
            while r.p < b.len() {
                out.push(r.varint()? as u32);
            }
        }
        V::Var(x) => out.push(x as u32),
        _ => return Err("pb: expected uint32".into()),
    }
    Ok(())
}
fn f_of(v: V) -> Res<f32> {
    match v {
        V::Fix32(x) => Ok(f32::from_bits(x)),
        _ => Err("pb: expected float".into()),
    }
}
fn len_of(v: V<'_>) -> Res<&[u8]> {
    match v {
        V::Len(b) => Ok(b),
        _ => Err("pb: expected message".into()),
    }
}

pub fn decode_mass(b: &[u8]) -> Res<Mass> {
    let mut m = Mass::default();
    let mut r = Rd { b, p: 0 };
    while let Some((f, v)) = r.field()? {
        match f {
            1 => m.name = s_of(v)?,
            2 => m.color = s_of(v)?,
            3 => {
                let mut p = Pink::default();
                let mut r = Rd { b: len_of(v)?, p: 0 };
                while let Some((f, v)) = r.field()? {
                    match f {
                        1 => {
                            let (mut lo, mut hi) = (0.0, 0.0);
                            let mut r = Rd { b: len_of(v)?, p: 0 };
                            while let Some((f, v)) = r.field()? {
                                match f {
                                    1 => lo = f_of(v)?,
                                    2 => hi = f_of(v)?,
                                    _ => {}
                                }
                            }
                            p.bands.extend([lo, hi]);
                        }
                        2 => p.share = f_of(v)?,
                        _ => {}
                    }
                }
                m.pink = Some(p);
            }
            4 => {
                let mut s = Solid::default();
                let mut r = Rd { b: len_of(v)?, p: 0 };
                while let Some((f, v)) = r.field()? {
                    match f {
                        1 => s.ty = s_of(v)?,
                        2 => s.label = s_of(v)?,
                        3 => pf32(v, &mut s.center)?,
                        4 => pf32(v, &mut s.radii)?,
                        5 => pf32(v, &mut s.from)?,
                        6 => pf32(v, &mut s.to)?,
                        7 => s.radius = f_of(v)?,
                        8 => pf32(v, &mut s.points)?,
                        _ => {}
                    }
                }
                m.solids.push(s);
            }
            5 => {
                let mut me = Mesh::default();
                let mut r = Rd { b: len_of(v)?, p: 0 };
                while let Some((f, v)) = r.field()? {
                    match f {
                        1 => pf32(v, &mut me.verts)?,
                        2 => pu32(v, &mut me.faces)?,
                        _ => {}
                    }
                }
                m.mesh = Some(me);
            }
            6 => pu32(v, &mut m.knot_group)?,
            _ => {}
        }
    }
    Ok(m)
}

// ───────────────────────── protobuf -> JSON ─────────────────────────

fn jstr<W: Write>(w: &mut W, s: &str) -> Res<()> {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    io(w.write_all(o.as_bytes()))
}
fn jfloats<W: Write>(w: &mut W, v: &[f32], group: usize) -> Res<()> {
    if group > 0 && v.len() % group != 0 {
        return Err("pb: array length not a multiple of group size".into());
    }
    io(w.write_all(b"["))?;
    for (i, x) in v.iter().enumerate() {
        if !x.is_finite() {
            return Err("pb: non-finite float".into());
        }
        if group > 0 {
            if i % group == 0 {
                io(w.write_all(if i == 0 { b"[" } else { b",[" }))?;
            } else {
                io(w.write_all(b","))?;
            }
        } else if i > 0 {
            io(w.write_all(b","))?;
        }
        io(write!(w, "{x}"))?;
        if group > 0 && i % group == group - 1 {
            io(w.write_all(b"]"))?;
        }
    }
    io(w.write_all(b"]"))
}
fn juints<W: Write>(w: &mut W, v: &[u32], group: usize) -> Res<()> {
    if group > 0 && v.len() % group != 0 {
        return Err("pb: array length not a multiple of group size".into());
    }
    io(w.write_all(b"["))?;
    for (i, x) in v.iter().enumerate() {
        if group > 0 {
            if i % group == 0 {
                io(w.write_all(if i == 0 { b"[" } else { b",[" }))?;
            } else {
                io(w.write_all(b","))?;
            }
        } else if i > 0 {
            io(w.write_all(b","))?;
        }
        io(write!(w, "{x}"))?;
        if group > 0 && i % group == group - 1 {
            io(w.write_all(b"]"))?;
        }
    }
    io(w.write_all(b"]"))
}

pub fn write_mass_json<W: Write>(w: &mut W, m: &Mass) -> Res<()> {
    io(w.write_all(b"{\"name\":"))?;
    jstr(w, &m.name)?;
    if !m.color.is_empty() {
        io(w.write_all(b",\"color\":"))?;
        jstr(w, &m.color)?;
    }
    if let Some(p) = &m.pink {
        io(w.write_all(b",\"pink\":{\"bands\":"))?;
        jfloats(w, &p.bands, 2)?;
        io(write!(w, ",\"share\":{}}}", p.share))?;
    }
    if !m.solids.is_empty() {
        io(w.write_all(b",\"solids\":["))?;
        for (i, s) in m.solids.iter().enumerate() {
            if i > 0 {
                io(w.write_all(b","))?;
            }
            io(w.write_all(b"{\"type\":"))?;
            jstr(w, &s.ty)?;
            io(w.write_all(b",\"label\":"))?;
            jstr(w, &s.label)?;
            for (k, v, g) in [("center", &s.center, 0), ("radii", &s.radii, 0), ("from", &s.from, 0), ("to", &s.to, 0), ("points", &s.points, 3)] {
                if !v.is_empty() {
                    io(write!(w, ",\"{k}\":"))?;
                    jfloats(w, v, g)?;
                }
            }
            if s.radius != 0.0 || matches!(s.ty.as_str(), "sphere" | "capsule") {
                io(write!(w, ",\"radius\":{}", s.radius))?;
            }
            io(w.write_all(b"}"))?;
        }
        io(w.write_all(b"]"))?;
    }
    if let Some(me) = &m.mesh {
        io(w.write_all(b",\"mesh\":{\"verts\":"))?;
        jfloats(w, &me.verts, 3)?;
        io(w.write_all(b",\"faces\":"))?;
        juints(w, &me.faces, 3)?;
        io(w.write_all(b"}"))?;
    }
    if !m.knot_group.is_empty() {
        io(w.write_all(b",\"knot_group\":"))?;
        juints(w, &m.knot_group, 0)?;
    }
    io(w.write_all(b"}"))
}

// ───────────────────────── file-level operations ─────────────────────────

fn open_json(p: &Path) -> Res<JsonR<BufReader<File>>> {
    Ok(JsonR::new(BufReader::with_capacity(1 << 20, io(File::open(p)).map_err(|e| format!("{}: {e}", p.display()))?)))
}

/// clay-data.json / clay-mesh.json -> ClayFile .pb. Returns skipped (unknown) keys.
pub fn file2pb(inp: &Path, out: &Path) -> Res<BTreeSet<String>> {
    let mut j = open_json(inp)?;
    let mut w = BufWriter::with_capacity(1 << 20, io(File::create(out))?);
    j.object(|j, k| match k {
        "masses" => {
            if j.null()? {
                return Ok(());
            }
            j.array(|j| {
                let m = read_mass(j)?;
                write_mass(&mut w, 1, &m)
            })
        }
        "_note" => {
            if !j.null()? {
                let mut b = Vec::new();
                put_str(&mut b, 2, &j.string()?);
                io(w.write_all(&b))?;
            }
            Ok(())
        }
        _ => j.unk("file", k),
    })?;
    io(w.flush())?;
    Ok(j.unknown)
}

/// clay-history.jsonl -> <out_dir>/<seq>.pb. Returns (seqs written, skipped keys).
pub fn history2pb(inp: &Path, out_dir: &Path) -> Res<(Vec<i64>, BTreeSet<String>)> {
    io(std::fs::create_dir_all(out_dir))?;
    let mut j = open_json(inp)?;
    let mut seqs = Vec::new();
    let mut n = 0;
    while j.ws()?.is_some() {
        n += 1;
        let tmp = out_dir.join(format!(".entry-{n}.tmp"));
        let mut w = BufWriter::with_capacity(1 << 20, io(File::create(&tmp))?);
        let mut seq = None;
        j.object(|j, k| {
            let mut b = Vec::new();
            match k {
                "seq" => {
                    let v = j.i64()?;
                    seq = Some(v);
                    tag(&mut b, 1, 0);
                    varint(&mut b, v as u64);
                }
                "time" | "at" => {
                    put_str(&mut b, 2, &j.opt_string()?);
                    if k == "at" {
                        b.extend_from_slice(&[8 << 3, 1]);
                    }
                }
                "form" => {
                    put_str(&mut b, 3, &j.opt_string()?);
                    b.extend_from_slice(&[9 << 3, 1]);
                }
                "step" => put_str(&mut b, 4, &j.opt_string()?),
                "reason" => put_str(&mut b, 5, &j.opt_string()?),
                "backfilled" => {
                    if j.boolean()? {
                        b.extend_from_slice(&[7 << 3, 1]);
                    }
                }
                "masses" => {
                    if !j.null()? {
                        j.array(|j| {
                            let m = read_mass(j)?;
                            write_mass(&mut w, 6, &m)
                        })?;
                    }
                }
                _ => j.unk("entry", k)?,
            }
            io(w.write_all(&b))
        })?;
        io(w.flush())?;
        drop(w);
        let seq = seq.ok_or(format!("history line {n}: no seq"))?;
        io(std::fs::rename(&tmp, out_dir.join(format!("{seq}.pb"))))?;
        seqs.push(seq);
    }
    Ok((seqs, j.unknown))
}

fn read_varint<R: Read>(r: &mut R) -> Res<Option<u64>> {
    let (mut v, mut first) = (0u64, true);
    for sh in (0..70).step_by(7) {
        let mut c = [0u8; 1];
        if io(r.read(&mut c))? == 0 {
            return if first { Ok(None) } else { Err("pb: truncated".into()) };
        }
        first = false;
        v |= ((c[0] & 0x7f) as u64) << sh;
        if c[0] < 0x80 {
            return Ok(Some(v));
        }
    }
    Err("pb: varint too long".into())
}

/// .pb -> JSON (ClayFile, or Entry with `entry`). Streams mass by mass.
pub fn pb2json(inp: &Path, out: &Path, entry: bool) -> Res<()> {
    let mut r = BufReader::with_capacity(1 << 20, io(File::open(inp)).map_err(|e| format!("{}: {e}", inp.display()))?);
    let mut w = BufWriter::with_capacity(1 << 20, io(File::create(out))?);
    io(w.write_all(b"{\"masses\":["))?;
    let mut nm = 0;
    let (mut seq, mut time, mut form, mut step, mut reason) = (None, String::new(), String::new(), String::new(), String::new());
    let (mut backfilled, mut at_style, mut has_form) = (false, false, false);
    let mut note = String::new();
    let mass_field = if entry { 6 } else { 1 };
    while let Some(t) = read_varint(&mut r)? {
        let (f, wt) = ((t >> 3) as u32, t & 7);
        match wt {
            0 => {
                let v = read_varint(&mut r)?.ok_or("pb: truncated")?;
                match (entry, f) {
                    (true, 1) => seq = Some(v as i64),
                    (true, 7) => backfilled = v != 0,
                    (true, 8) => at_style = v != 0,
                    (true, 9) => has_form = v != 0,
                    _ => {}
                }
            }
            2 => {
                let n = read_varint(&mut r)?.ok_or("pb: truncated")? as usize;
                let mut b = vec![0u8; n];
                io(r.read_exact(&mut b))?;
                if f == mass_field {
                    if nm > 0 {
                        io(w.write_all(b","))?;
                    }
                    nm += 1;
                    write_mass_json(&mut w, &decode_mass(&b)?)?;
                } else {
                    let s = String::from_utf8(b).map_err(|e| e.to_string())?;
                    match (entry, f) {
                        (true, 2) => time = s,
                        (true, 3) => form = s,
                        (true, 4) => step = s,
                        (true, 5) => reason = s,
                        (false, 2) => note = s,
                        _ => {}
                    }
                }
            }
            5 => io(r.read_exact(&mut [0u8; 4]))?,
            1 => io(r.read_exact(&mut [0u8; 8]))?,
            _ => return Err(format!("pb: unsupported wire type {wt}")),
        }
    }
    io(w.write_all(b"]"))?;
    if entry {
        io(write!(w, ",\"seq\":{}", seq.ok_or("entry: no seq")?))?;
        io(write!(w, ",\"{}\":", if at_style { "at" } else { "time" }))?;
        jstr(&mut w, &time)?;
        if has_form {
            io(w.write_all(b",\"form\":"))?;
            jstr(&mut w, &form)?;
        }
        io(w.write_all(b",\"step\":"))?;
        jstr(&mut w, &step)?;
        io(w.write_all(b",\"reason\":"))?;
        jstr(&mut w, &reason)?;
        if backfilled {
            io(w.write_all(b",\"backfilled\":true"))?;
        }
    } else if !note.is_empty() {
        io(w.write_all(b",\"_note\":"))?;
        jstr(&mut w, &note)?;
    }
    io(w.write_all(b"}\n"))?;
    io(w.flush())
}

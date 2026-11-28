use crate::math::V3;

pub type Tri = [V3; 3];

struct Node {
    min: V3,
    max: V3,
    a: u32, // leaf: first tri / internal: left
    b: u32, // leaf: count / internal: right
    leaf: bool,
}

pub struct Bvh {
    tris: Vec<Tri>,
    nodes: Vec<Node>,
}

fn sub(a: V3, b: V3) -> V3 { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
fn dot(a: V3, b: V3) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn axpy(a: V3, k: f64, d: V3) -> V3 { [a[0] + k * d[0], a[1] + k * d[1], a[2] + k * d[2]] }

fn seg_d2(p: V3, a: V3, b: V3) -> f64 {
    let ab = sub(b, a);
    let l = dot(ab, ab);
    let t = if l > 0.0 { (dot(sub(p, a), ab) / l).clamp(0.0, 1.0) } else { 0.0 };
    let q = sub(p, axpy(a, t, ab));
    dot(q, q)
}

/// Squared shortest distance from a point to a triangle (face, edge or vertex).
pub fn tri_d2(p: V3, t: &Tri) -> f64 {
    let [a, b, c] = *t;
    let (ab, ac) = (sub(b, a), sub(c, a));
    let n = cross(ab, ac);
    if dot(n, n) < 1e-30 {
        return seg_d2(p, a, b).min(seg_d2(p, b, c)).min(seg_d2(p, a, c));
    }
    let ap = sub(p, a);
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    let cl = if d1 <= 0.0 && d2 <= 0.0 {
        a
    } else {
        let bp = sub(p, b);
        let (d3, d4) = (dot(ab, bp), dot(ac, bp));
        if d3 >= 0.0 && d4 <= d3 {
            b
        } else {
            let vc = d1 * d4 - d3 * d2;
            if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
                axpy(a, d1 / (d1 - d3), ab)
            } else {
                let cp = sub(p, c);
                let (d5, d6) = (dot(ab, cp), dot(ac, cp));
                if d6 >= 0.0 && d5 <= d6 {
                    c
                } else {
                    let vb = d5 * d2 - d1 * d6;
                    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
                        axpy(a, d2 / (d2 - d6), ac)
                    } else {
                        let va = d3 * d6 - d5 * d4;
                        if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
                            axpy(b, (d4 - d3) / ((d4 - d3) + (d5 - d6)), sub(c, b))
                        } else {
                            let s = 1.0 / (va + vb + vc);
                            axpy(axpy(a, vb * s, ab), vc * s, ac)
                        }
                    }
                }
            }
        }
    };
    let d = sub(p, cl);
    dot(d, d)
}

/// Möller–Trumbore with an axis-aligned ray. Only hits with t > 1e-7 and |det| > 1e-10 count.
fn mt_hit(o: V3, axis: usize, t: &Tri) -> bool {
    let mut d = [0.0; 3];
    d[axis] = 1.0;
    let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
    let pv = cross(d, e2);
    let det = dot(e1, pv);
    if det.abs() <= 1e-10 {
        return false;
    }
    let inv = 1.0 / det;
    let tv = sub(o, t[0]);
    let u = dot(tv, pv) * inv;
    if !(0.0..=1.0).contains(&u) {
        return false;
    }
    let qv = cross(tv, e1);
    let v = dot(d, qv) * inv;
    if v < 0.0 || u + v > 1.0 {
        return false;
    }
    dot(e2, qv) * inv > 1e-7
}

impl Bvh {
    pub fn new(mut tris: Vec<Tri>) -> Bvh {
        let mut nodes = Vec::with_capacity(tris.len() / 2 + 1);
        if !tris.is_empty() {
            build(&mut tris, 0, &mut nodes);
        }
        Bvh { tris, nodes }
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    fn box_d2(n: &Node, p: V3) -> f64 {
        let mut s = 0.0;
        for i in 0..3 {
            let d = (n.min[i] - p[i]).max(p[i] - n.max[i]).max(0.0);
            s += d * d;
        }
        s
    }

    pub fn dist(&self, p: V3) -> f64 {
        let mut best = f64::INFINITY;
        if self.nodes.is_empty() {
            return best;
        }
        let mut st = Vec::with_capacity(64);
        st.push(0u32);
        while let Some(i) = st.pop() {
            let n = &self.nodes[i as usize];
            if Self::box_d2(n, p) >= best {
                continue;
            }
            if n.leaf {
                for t in &self.tris[n.a as usize..(n.a + n.b) as usize] {
                    best = best.min(tri_d2(p, t));
                }
            } else {
                let (dl, dr) = (Self::box_d2(&self.nodes[n.a as usize], p), Self::box_d2(&self.nodes[n.b as usize], p));
                if dl < dr {
                    st.push(n.b);
                    st.push(n.a);
                } else {
                    st.push(n.a);
                    st.push(n.b);
                }
            }
        }
        best.sqrt()
    }

    /// Number of intersections of a ray along +axis.
    pub fn ray_count(&self, o: V3, axis: usize) -> u32 {
        let mut cnt = 0;
        if self.nodes.is_empty() {
            return 0;
        }
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut st = Vec::with_capacity(64);
        st.push(0u32);
        while let Some(i) = st.pop() {
            let n = &self.nodes[i as usize];
            let eps = 1e-12;
            if n.max[axis] < o[axis] || o[u] < n.min[u] - eps || o[u] > n.max[u] + eps || o[v] < n.min[v] - eps || o[v] > n.max[v] + eps {
                continue;
            }
            if n.leaf {
                cnt += self.tris[n.a as usize..(n.a + n.b) as usize].iter().filter(|t| mt_hit(o, axis, t)).count() as u32;
            } else {
                st.push(n.a);
                st.push(n.b);
            }
        }
        cnt
    }
}

fn build(tris: &mut [Tri], base: usize, nodes: &mut Vec<Node>) -> u32 {
    let (mut mn, mut mx) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    let (mut cmn, mut cmx) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for t in tris.iter() {
        for i in 0..3 {
            let c = (t[0][i] + t[1][i] + t[2][i]) / 3.0;
            cmn[i] = cmn[i].min(c);
            cmx[i] = cmx[i].max(c);
            for v in t {
                mn[i] = mn[i].min(v[i]);
                mx[i] = mx[i].max(v[i]);
            }
        }
    }
    let idx = nodes.len() as u32;
    let axis = (0..3).max_by(|&a, &b| (cmx[a] - cmn[a]).total_cmp(&(cmx[b] - cmn[b]))).unwrap();
    if tris.len() <= 4 || cmx[axis] - cmn[axis] <= 0.0 {
        nodes.push(Node { min: mn, max: mx, a: base as u32, b: tris.len() as u32, leaf: true });
        return idx;
    }
    nodes.push(Node { min: mn, max: mx, a: 0, b: 0, leaf: false });
    let mid = tris.len() / 2;
    tris.select_nth_unstable_by(mid, |x, y| {
        let c = |t: &Tri| t[0][axis] + t[1][axis] + t[2][axis];
        c(x).total_cmp(&c(y))
    });
    let (l, r) = tris.split_at_mut(mid);
    let a = build(l, base, nodes);
    let b = build(r, base + mid, nodes);
    nodes[idx as usize].a = a;
    nodes[idx as usize].b = b;
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(s: &mut u64) -> f64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*s >> 11) as f64) / ((1u64 << 53) as f64)
    }

    #[test]
    fn dist_matches_brute_force() {
        let mut s = 12345;
        let tris: Vec<Tri> = (0..500)
            .map(|_| {
                let o = [rng(&mut s), rng(&mut s), rng(&mut s)];
                let mut v = |_: usize| [o[0] + rng(&mut s) * 0.1, o[1] + rng(&mut s) * 0.1, o[2] + rng(&mut s) * 0.1];
                [v(0), v(1), v(2)]
            })
            .collect();
        let bvh = Bvh::new(tris.clone());
        for _ in 0..300 {
            let p = [rng(&mut s) * 1.4 - 0.2, rng(&mut s) * 1.4 - 0.2, rng(&mut s) * 1.4 - 0.2];
            let bf = tris.iter().map(|t| tri_d2(p, t)).fold(f64::INFINITY, f64::min).sqrt();
            assert!((bvh.dist(p) - bf).abs() < 1e-12);
            for axis in [0, 2] {
                let bf = tris.iter().filter(|t| mt_hit(p, axis, t)).count() as u32;
                assert_eq!(bvh.ray_count(p, axis), bf);
            }
        }
    }


    /// Independent reference: min over (edge distances, plane projection if it lands inside the face).
    fn ref_d2(p: V3, t: &Tri) -> f64 {
        let len = |v: V3| dot(v, v).sqrt();
        let mut best = f64::INFINITY;
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (e, ap) = (sub(b, a), sub(p, a));
            let k = dot(ap, e) / dot(e, e);
            let d = if k <= 0.0 { len(ap) } else if k >= 1.0 { len(sub(p, b)) } else { len(cross(ap, e)) / len(e) };
            best = best.min(d);
        }
        let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
        let inside = [(0, 1), (1, 2), (2, 0)].iter().all(|&(i, j)| dot(cross(sub(t[j], t[i]), sub(p, t[i])), n) >= 0.0);
        if inside {
            best = best.min(dot(sub(p, t[0]), n).abs() / len(n));
        }
        best * best
    }

    #[test]
    fn tri_d2_matches_independent_reference() {
        let mut s = 777;
        for _ in 0..20000 {
            let mut v = || [rng(&mut s) * 2.0 - 1.0, rng(&mut s) * 2.0 - 1.0, rng(&mut s) * 2.0 - 1.0];
            let t = [v(), v(), v()];
            let p = v();
            let (a, b) = (tri_d2(p, &t), ref_d2(p, &t));
            assert!((a - b).abs() < 1e-12, "{a} vs {b} for {t:?} {p:?}");
        }
    }

    #[test]
    fn point_triangle_regions() {
        let t = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        assert!((tri_d2([0.2, 0.2, 3.0], &t) - 9.0).abs() < 1e-12); // face
        assert!((tri_d2([2.0, 0.0, 0.0], &t) - 1.0).abs() < 1e-12); // vertex
        assert!((tri_d2([1.0, 1.0, 0.0], &t) - 0.5).abs() < 1e-12); // edge
    }
}

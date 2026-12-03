use serde_json::{json, Value};
use std::path::PathBuf;
use vrm_pen::claypb;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("claypb-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

/// missing / null / empty array are equivalent; floats within 2e-3; everything else exact.
fn norm(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), norm(v))).filter(|(_, v)| !v.is_null()).collect()),
        Value::Array(a) if a.is_empty() => Value::Null,
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        o => o.clone(),
    }
}
fn same(a: &Value, b: &Value, path: &str) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let ks: std::collections::BTreeSet<_> = x.keys().chain(y.keys()).collect();
            for k in ks {
                same(x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null), &format!("{path}.{k}"));
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path} len");
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                same(p, q, &format!("{path}[{i}]"));
            }
        }
        (Value::Number(x), Value::Number(y)) if x.is_f64() || y.is_f64() => {
            assert!((x.as_f64().unwrap() - y.as_f64().unwrap()).abs() <= 2e-3, "{path}: {x} vs {y}")
        }
        _ => assert_eq!(a, b, "{path}"),
    }
}

fn masses() -> Value {
    json!([
        {"color": "#aabbcc", "name": "髪A\n\"q\"", "pink": {"bands": [[0.1, 0.5], [0.6, 1]], "share": 0.25},
         "mesh": {"verts": [[0.0, 1.25, -3.5], [100.0, 2, 3], [4.5, 5, 6.75]], "faces": [[0, 1, 2], [2, 1, 70000]]},
         "knot_group": [0, 5, 300], "solids": [
           {"type": "ellipsoid", "label": "e", "center": [1, 2, 3], "radii": [4, 5, 6]},
           {"type": "sphere", "label": "s", "center": [1, 2, 3], "radius": 7.5},
           {"type": "capsule", "label": "c", "from": [0, 0, 0], "to": [1, 1, 1], "radius": 2},
           {"type": "tube", "label": "t", "points": [[0, 0, 0], [1, 1, 1]], "radii": [1, 2]}]},
        {"name": "体", "solids": []},
        {"name": "empty-mesh", "pink": null, "mesh": {"verts": [], "faces": []}}
    ])
}

#[test]
fn file_roundtrip() {
    let (i, p, o) = (tmp("f.json"), tmp("f.pb"), tmp("f.out.json"));
    let src = json!({"_note": "メモ", "masses": masses()});
    std::fs::write(&i, src.to_string()).unwrap();
    assert!(claypb::file2pb(&i, &p).unwrap().is_empty());
    claypb::pb2json(&p, &o, false).unwrap();
    let got: Value = serde_json::from_str(&std::fs::read_to_string(&o).unwrap()).unwrap();
    same(&norm(&src), &norm(&got), "$");
}

#[test]
fn history_roundtrip_old_and_new_styles() {
    let (i, d) = (tmp("h.jsonl"), tmp("hist"));
    let old = json!({"masses": masses(), "seq": 1, "at": "t0", "step": "s", "reason": "r", "backfilled": true});
    let new = json!({"seq": 2, "time": "t1", "form": "f", "step": "s2", "reason": "r2", "masses": masses()});
    std::fs::write(&i, format!("{old}\n\n{new}\n")).unwrap();
    let (seqs, unk) = claypb::history2pb(&i, &d).unwrap();
    assert_eq!(seqs, vec![1, 2]);
    assert!(unk.is_empty());
    for (n, src) in [(1, old), (2, new)] {
        let o = tmp("e.json");
        claypb::pb2json(&d.join(format!("{n}.pb")), &o, true).unwrap();
        let got: Value = serde_json::from_str(&std::fs::read_to_string(&o).unwrap()).unwrap();
        same(&norm(&src), &norm(&got), "$");
        assert_eq!(src.get("at").is_some(), got.get("at").is_some());
        assert_eq!(src.get("form").is_some(), got.get("form").is_some());
    }
}

#[test]
fn unknown_keys_are_reported_and_skipped() {
    let (i, p) = (tmp("u.json"), tmp("u.pb"));
    std::fs::write(&i, r#"{"masses":[{"name":"a","zzz":{"x":[1,2,{"y":null}]},"mesh":{"verts":[],"w":1}}]}"#).unwrap();
    let unk = claypb::file2pb(&i, &p).unwrap();
    assert!(unk.contains("mass.zzz") && unk.contains("mesh.w"), "{unk:?}");
}

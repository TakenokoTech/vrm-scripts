use serde_json::Value;
use vrm_pen::raycount;

fn load(p: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[test]
fn fixtures_match_expected() {
    let f = "fixtures/raycount";
    for tag in ["squatA-R3", "playA-R3", "squatA-S2", "playA-S2", "settle-R3", "settle-S2"] {
        let dump = load(&format!("{f}/{tag}.json"));
        let e = load(&format!("{f}/expected/{tag}.json"));
        let o = if tag.starts_with("settle") {
            raycount::run_rest(&dump, &format!("{f}/body-tris.json")).unwrap()
        } else {
            raycount::run_posed(&dump, -0.416, -0.064, 128).unwrap()
        };
        for (k, v) in e.as_object().unwrap() {
            let g = &o[k];
            match k.as_str() {
                "clearance_min_mm" | "clearance_p5_mm" => assert!((g.as_f64().unwrap() - v.as_f64().unwrap()).abs() <= 0.01, "{tag} {k}"),
                "deepest" if !v.is_null() => {
                    for (kk, vv) in v.as_object().unwrap() {
                        if kk.starts_with('y') {
                            assert!((g[kk].as_f64().unwrap() - vv.as_f64().unwrap()).abs() <= 1e-6, "{tag} {kk}");
                        } else {
                            assert_eq!(&g[kk], vv, "{tag} {kk}");
                        }
                    }
                }
                _ => assert_eq!(g, v, "{tag} {k}"),
            }
        }
    }
}

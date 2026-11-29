//! SPRING-MEASURE-SPEC §5 acceptance on the spring-measure fixtures (golden from the browser harness).
//! The fixtures (~23 MB) are not committed: point SPRING_MEASURE_DIR at them (default `fixtures/spring-measure`);
//! the test skips when they are absent.
use serde_json::Value;
use std::path::PathBuf;
use std::time::Instant;
use vrm_pen::{raycount, springdump};
use vrm_pen::springdump::{Mode, Opts};

fn dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var("SPRING_MEASURE_DIR").unwrap_or_else(|_| "fixtures/spring-measure".into()));
    d.join("model-drapeT3-sotai.vrm").exists().then_some(d)
}

fn rd(p: PathBuf) -> Value {
    serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap()
}

fn dist(a: &Value, b: &Value) -> f64 {
    (0..3).map(|k| (a[k].as_f64().unwrap() - b[k].as_f64().unwrap()).powi(2)).sum::<f64>().sqrt()
}

fn compare(got: &Value, gold: &Value) {
    let (gj, hj) = (got["joints"].as_array().unwrap(), gold["joints"].as_array().unwrap());
    assert_eq!(gj.len(), hj.len());
    let mut jmax = 0.0f64;
    for (a, b) in gj.iter().zip(hj) {
        assert_eq!(a["name"], b["name"]);
        jmax = jmax.max(dist(&a["pos"], &b["pos"]));
    }
    assert!(jmax <= 0.002, "joint max {jmax}");
    let (gm, hm) = (got["meshes"].as_array().unwrap(), gold["meshes"].as_array().unwrap());
    assert_eq!(gm.len(), hm.len());
    for (a, b) in gm.iter().zip(hm) {
        for k in ["mesh", "materials", "kind", "idx"] {
            assert_eq!(a.get(k), b.get(k), "{k}");
        }
        let (pa, pb) = (a["pos"].as_array().unwrap(), b["pos"].as_array().unwrap());
        assert_eq!(pa.len(), pb.len());
        let d: Vec<f64> = pa.iter().zip(pb).map(|(x, y)| dist(x, y)).collect();
        let (mx, mean) = (d.iter().cloned().fold(0.0, f64::max), d.iter().sum::<f64>() / d.len() as f64);
        eprintln!("{} joints max {:.4} mm, vertices max {:.4} mm mean {:.5} mm", a["mesh"], jmax * 1e3, mx * 1e3, mean * 1e3);
        assert!(mx <= 0.001 && mean <= 0.0001, "vertex max {mx} mean {mean}");
    }
}

#[test]
fn spring_measure_acceptance() {
    let Some(d) = dir() else { eprintln!("spring-measure fixtures absent; skipped"); return };
    let model = d.join("model-drapeT3-sotai.vrm");
    let model = model.to_str().unwrap();
    let (pose, play) = (rd(d.join("pose-kiss-squat-a.json")), rd(d.join("play-kiss-squat-a.json")));
    let exp = rd(d.join("expected-raycount.json"));
    let t0 = Instant::now();
    let rest = springdump::run(Mode::Rest, &Opts { model_arg: model, steps: 300, pose: None, play: None }).unwrap();
    let posed = springdump::run(Mode::Posed, &Opts { model_arg: model, steps: 300, pose: Some(&pose), play: None }).unwrap();
    let played = springdump::run(Mode::Play, &Opts { model_arg: model, steps: 300, pose: None, play: Some(&play) }).unwrap();
    let el = t0.elapsed().as_secs_f64();
    eprintln!("3 modes: {el:.2}s");
    assert!(el < 10.0);
    for (got, gold) in [(&rest, "rest-T3"), (&posed, "posed-T3"), (&played, "play-T3")] {
        compare(got, &rd(d.join(format!("golden/{gold}.json"))));
    }
    assert!(rest["meshes"][0].get("idx").is_none());
    let same = |got: Value, key: &str| {
        for k in ["inside", "front", "ring_bands", "angle_bands"] {
            assert_eq!(got.get(k), exp[key].get(k), "{key}.{k}");
        }
    };
    same(raycount::run_posed(&posed, -0.416, -0.064, 128).unwrap(), "posed-T3");
    same(raycount::run_posed(&played, -0.416, -0.064, 128).unwrap(), "play-T3");
    same(raycount::run_rest(&rest, model).unwrap(), "rest-T3");
}

use serde_json::Value;
use vrm_pen::glb::Glb;
use vrm_pen::spring::{self, Job, Model};

fn rd(p: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(format!("tests/fixtures/spring-sim/{p}")).unwrap()).unwrap()
}

fn model() -> Model {
    Model::from_glb(&Glb { json: rd("synth-model.json"), bin: vec![] }).unwrap()
}

/// Reference = real @pixiv/three-vrm-springbone 3.6.0 (tools/gen_spring_ref.mjs). Spec §5 tolerance: 2 mm.
fn max_err(job_file: &str, ref_file: &str) -> f64 {
    let m = model();
    let job = Job::parse(&rd(job_file), &m).unwrap();
    let out = spring::run_sim(&m, &job).unwrap();
    let rf = rd(ref_file);
    let (a, b) = (out["frames"].as_array().unwrap(), rf["frames"].as_array().unwrap());
    assert_eq!(a.len(), b.len());
    let mut worst = 0.0f64;
    for (fa, fb) in a.iter().zip(b) {
        let (pa, pb) = (fa.as_array().unwrap(), fb.as_array().unwrap());
        assert_eq!(pa.len(), pb.len());
        for (x, y) in pa.iter().zip(pb) {
            for k in 0..3 {
                worst = worst.max((x[k].as_f64().unwrap() - y[k].as_f64().unwrap()).abs());
            }
        }
    }
    worst
}

#[test]
fn matches_three_vrm_default() {
    let e = max_err("synth-job.json", "synth-job-ref.json");
    println!("max err {e}");
    assert!(e < 0.002, "{e}");
}

#[test]
fn matches_three_vrm_soft_overrides() {
    let e = max_err("synth-job-soft.json", "synth-job-soft-ref.json");
    println!("max err {e}");
    assert!(e < 0.002, "{e}");
}

#[test]
fn unsupported_inputs_error() {
    let mut j = rd("synth-model.json");
    j["extensions"]["VRMC_springBone"]["springs"][0].as_object_mut().unwrap().remove("center");
    assert!(Model::from_glb(&Glb { json: j, bin: vec![] }).err().unwrap().contains("center"));
    let mut j = rd("synth-model.json");
    j["extensions"]["VRMC_springBone"]["colliders"][0]["shape"] = serde_json::json!({"plane": {"normal": [0, 1, 0]}});
    assert!(Model::from_glb(&Glb { json: j, bin: vec![] }).err().unwrap().contains("plane"));
}

#[test]
fn batch_and_fit_recover_known_params() {
    let m = model();
    let job = Job::parse(&rd("synth-job.json"), &m).unwrap();
    let truth = serde_json::json!([{"match": "Skirt", "stiffness_scale": 0.6, "drag": 0.1, "gravity": 0.2}]);
    let scores = spring::run_batch(&m, &job, &serde_json::json!([{"name": "soft", "overrides": truth}, {"name": "base", "overrides": []}])).unwrap();
    let s = scores["scores"].as_array().unwrap();
    assert_ne!(s[0]["metrics"], s[1]["metrics"]);
    let mut fit_job = rd("synth-job.json");
    fit_job["overrides"] = serde_json::json!([{"match": "Skirt", "stiffness_scale": 1.0, "drag": 0.5, "gravity": 0.0}]);
    let fj = Job::parse(&fit_job, &m).unwrap();
    let res = spring::run_fit(&m, &fj, &serde_json::json!({"metrics": s[0]["metrics"]})).unwrap();
    assert_eq!(res["within_tolerance"], true);
    // trajectory target (real fixture format: frames[frame][joint][xyz]) pins the parameters down
    let target = rd("synth-job-soft-ref.json");
    let res = spring::run_fit(&m, &fj, &target).unwrap();
    println!("{}", serde_json::to_string_pretty(&res).unwrap());
    assert_eq!(res["within_tolerance"], true);
    let o = &res["overrides"][0];
    assert!((o["stiffness_scale"].as_f64().unwrap() - 0.6).abs() < 0.05);
    assert!((o["drag"].as_f64().unwrap() - 0.1).abs() < 0.03);
    assert!((o["gravity"].as_f64().unwrap() - 0.2).abs() < 0.05);
}

/// Spec §5 acceptance on the real Raimu fixtures; skipped when the files are absent.
#[test]
fn raimu_fixtures_within_2mm() {
    let dir = "tests/fixtures/spring-sim";
    for (vrm, trace, soft) in [("raimu-face1body1-proto-skirt-sway.vrm", "raimu-skirt-sway-trace.json", false), ("raimu-face1body1-proto-skirt-sway-soft.vrm", "raimu-skirt-sway-soft-trace.json", true)] {
        let (vp, tp) = (format!("{dir}/{vrm}"), format!("{dir}/{trace}"));
        if !std::path::Path::new(&vp).exists() || !std::path::Path::new(&tp).exists() { eprintln!("skip {vrm}"); continue; }
        let m = Model::load(std::path::Path::new(&vp)).unwrap();
        let rf = rd(trace);
        let mut jj = serde_json::json!({"dt": rf["dt"], "steps": rf["steps"], "record_every": rf["every"], "match": rf["match"],
            "motion": [{"bone": "J_Bip_C_Hips", "axis": "y", "keys": [[0.0, 0.0], [0.15, 0.38], [1.5, 0.38]]}]});
        let _ = soft; // the soft .vrm already carries the soft values, so no overrides are needed
        jj["overrides"] = serde_json::json!([]);
        let out = spring::run_sim(&m, &Job::parse(&jj, &m).unwrap()).unwrap();
        assert_eq!(out["joints"], rf["joints"], "joint order/names");
        let (a, b) = (out["frames"].as_array().unwrap(), rf["frames"].as_array().unwrap());
        assert_eq!(a.len(), b.len());
        let mut worst = 0.0f64;
        for (fa, fb) in a.iter().zip(b) { for (x, y) in fa.as_array().unwrap().iter().zip(fb.as_array().unwrap()) { for k in 0..3 { worst = worst.max((x[k].as_f64().unwrap() - y[k].as_f64().unwrap()).abs()); } } }
        println!("{vrm}: max err {:.3} mm", worst * 1000.0);
        assert!(worst < 0.002, "{vrm}: {worst}");
    }
}

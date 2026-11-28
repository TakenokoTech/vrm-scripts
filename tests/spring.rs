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
        assert_eq!(fa["step"], fb["step"]);
        let (pa, pb) = (fa["positions"].as_array().unwrap(), fb["positions"].as_array().unwrap());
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
    j["extensions"]["VRMC_springBone"]["colliders"][0]["shape"] = serde_json::json!({"capsule": {"radius": 0.1}});
    assert!(Model::from_glb(&Glb { json: j, bin: vec![] }).err().unwrap().contains("capsule"));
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
    println!("{}", serde_json::to_string_pretty(&res).unwrap());
    assert_eq!(res["within_tolerance"], true);
}

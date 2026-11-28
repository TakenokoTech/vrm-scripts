use serde_json::Value;
use std::process::exit;
use vrm_pen::spring::{self, Job, Model};

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    exit(1)
}

fn flag(a: &[String], n: &str) -> Option<String> {
    a.iter().position(|x| x == n).and_then(|i| a.get(i + 1)).cloned()
}

fn read_json(p: &str) -> Value {
    let s = std::fs::read_to_string(p).unwrap_or_else(|e| die(&format!("{p}: {e}")));
    serde_json::from_str(&s).unwrap_or_else(|e| die(&format!("{p}: {e}")))
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: vrm-spring sim <model.vrm> --job <job.json> [--out trace.json]\n       vrm-spring fit <model.vrm> --job <job.json> --target <target.json> [--out result.json]\n       vrm-spring batch <model.vrm> --job <job.json> --presets <presets.json> [--out scores.json]\n       vrm-spring inspect <model.vrm> --job <job.json>\n       vrm-spring diff <model.vrm> --job <job.json> --ref <trace.json>";
    let (Some(cmd), Some(vrm)) = (a.first(), a.get(1).filter(|s| !s.starts_with("--"))) else { die(usage) };
    let Some(jobp) = flag(&a, "--job") else { die(usage) };
    let m = Model::load(std::path::Path::new(vrm)).unwrap_or_else(|e| die(&e));
    let job = Job::parse(&read_json(&jobp), &m).unwrap_or_else(|e| die(&e));
    let res = match cmd.as_str() {
        "sim" => spring::run_sim(&m, &job),
        "fit" => match flag(&a, "--target") {
            Some(t) => spring::run_fit(&m, &job, &read_json(&t)),
            None => die(usage),
        },
        "inspect" => spring::run_inspect(&m, &job),
        "diff" => match flag(&a, "--ref") {
            Some(t) => spring::run_diff(&m, &job, &read_json(&t)),
            None => die(usage),
        },
        "batch" => match flag(&a, "--presets") {
            Some(p) => spring::run_batch(&m, &job, &read_json(&p)),
            None => die(usage),
        },
        _ => die(usage),
    }
    .unwrap_or_else(|e| die(&e));
    let s = serde_json::to_string_pretty(&res).unwrap();
    match flag(&a, "--out") {
        Some(p) => std::fs::write(&p, s).unwrap_or_else(|e| die(&format!("{p}: {e}"))),
        None => println!("{s}"),
    }
}

use std::path::PathBuf;
use std::process::exit;
use vrm_pen::{glb::Glb, skirtgen};

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    exit(1)
}

fn flag(a: &[String], n: &str) -> Option<String> {
    a.iter().position(|x| x == n).and_then(|i| a.get(i + 1)).cloned()
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: vrm-skirtgen <base.vrm> --config <config.json> --out-dir <dir>";
    let Some(base) = a.first().filter(|s| !s.starts_with("--")) else { die(usage) };
    let (Some(cfg), Some(out)) = (flag(&a, "--config"), flag(&a, "--out-dir")) else { die(usage) };
    let cfg_json: serde_json::Value = serde_json::from_slice(&std::fs::read(&cfg).unwrap_or_else(|e| die(&format!("{cfg}: {e}")))).unwrap_or_else(|e| die(&format!("{cfg}: {e}")));
    let cfg = skirtgen::Config::parse(&cfg_json).unwrap_or_else(|e| die(&e));
    let glb = Glb::parse(&std::fs::read(base).unwrap_or_else(|e| die(&format!("{base}: {e}")))).unwrap_or_else(|e| die(&e));
    skirtgen::run(&glb, &cfg, &PathBuf::from(out)).unwrap_or_else(|e| die(&e));
}

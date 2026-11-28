use std::path::PathBuf;
use std::process::exit;
use vrm_pen::meshfit;

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    exit(1)
}

fn flag(a: &[String], n: &str) -> Option<String> {
    a.iter().position(|x| x == n).and_then(|i| a.get(i + 1)).cloned()
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: vrm-meshfit <mesh.glb> --config <config.json> --candidates <candidates.json> [--out <scores.json>] [--render-dir <dir>]";
    let Some(mesh) = a.first().filter(|s| !s.starts_with("--")) else { die(usage) };
    let (Some(cfg), Some(cands)) = (flag(&a, "--config"), flag(&a, "--candidates")) else { die(usage) };
    let rd = flag(&a, "--render-dir").map(PathBuf::from);
    let out = meshfit::run(&PathBuf::from(mesh), &PathBuf::from(cfg), &PathBuf::from(cands), rd.as_deref()).unwrap_or_else(|e| die(&e));
    let s = serde_json::to_string_pretty(&out).unwrap();
    match flag(&a, "--out") {
        Some(p) => std::fs::write(&p, s).unwrap_or_else(|e| die(&format!("{p}: {e}"))),
        None => println!("{s}"),
    }
}

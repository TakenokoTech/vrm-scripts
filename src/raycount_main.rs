use serde_json::Value;
use std::process::exit;
use vrm_pen::raycount;

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    exit(1)
}

fn flag(a: &[String], n: &str) -> Option<String> {
    a.iter().position(|x| x == n).and_then(|i| a.get(i + 1)).cloned()
}

fn num<T: std::str::FromStr>(a: &[String], n: &str, d: T) -> T {
    match flag(a, n) {
        Some(s) => s.parse().unwrap_or_else(|_| die(&format!("{n}: invalid value '{s}'"))),
        None => d,
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: vrm-raycount posed --dump <dump.json> [--center-x -0.416] [--center-z -0.064] [--ring-size 128] [--out <result.json>]\n       vrm-raycount rest  --dump <dump.json> --body <base.vrm|body-tris.json> [--out <result.json>]";
    let Some(cmd) = a.first() else { die(usage) };
    let Some(dp) = flag(&a, "--dump") else { die(usage) };
    let s = std::fs::read_to_string(&dp).unwrap_or_else(|e| die(&format!("{dp}: {e}")));
    let dump: Value = serde_json::from_str(&s).unwrap_or_else(|e| die(&format!("{dp}: {e}")));
    let res = match cmd.as_str() {
        "posed" => raycount::run_posed(&dump, num(&a, "--center-x", -0.416), num(&a, "--center-z", -0.064), num(&a, "--ring-size", 128usize)),
        "rest" => match flag(&a, "--body") {
            Some(b) => raycount::run_rest(&dump, &b),
            None => die(usage),
        },
        _ => die(usage),
    }
    .unwrap_or_else(|e| die(&e));
    let out = serde_json::to_string_pretty(&res).unwrap();
    match flag(&a, "--out") {
        Some(p) => std::fs::write(&p, out).unwrap_or_else(|e| die(&format!("{p}: {e}"))),
        None => println!("{out}"),
    }
}

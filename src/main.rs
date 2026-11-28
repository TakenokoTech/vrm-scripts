use serde_json::Value;
use std::process::exit;
use vrm_pen::{blend, check, glb::Glb};

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn positional(args: &[String]) -> Vec<&String> {
    let mut out = vec![];
    let mut i = 0;
    while i < args.len() {
        if args[i].starts_with("--") {
            i += 2;
        } else {
            out.push(&args[i]);
            i += 1;
        }
    }
    out
}

fn die(msg: &str, code: i32) -> ! {
    eprintln!("error: {msg}");
    exit(code)
}

fn read_json(path: &str) -> Value {
    let s = std::fs::read_to_string(path).unwrap_or_else(|e| die(&format!("{path}: {e}"), 1));
    serde_json::from_str(&s).unwrap_or_else(|e| die(&format!("{path}: {e}"), 1))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage:\n  vrm-pen check <model.vrm> --garment <substr> [--body <substr>] [--poses <poses.json>] [--out <report.json>]\n  vrm-pen blend <in.vrm> <out.vrm> --garment <substr> --deltas <deltas.json>";
    let Some(cmd) = args.first() else { die(usage, 1) };
    let rest = &args[1..];
    let pos = positional(rest);
    let garment = flag(rest, "--garment").unwrap_or_else(|| die(&format!("--garment is required\n{usage}"), 1));
    match cmd.as_str() {
        "check" => {
            let [model] = pos[..] else { die(usage, 1) };
            let body = flag(rest, "--body").unwrap_or_else(|| "Body_00_SKIN".into());
            let poses = match flag(rest, "--poses") {
                Some(p) => check::parse_poses(&read_json(&p)).unwrap_or_else(|e| die(&e, 1)),
                None => check::default_poses(),
            };
            let data = std::fs::read(model).unwrap_or_else(|e| die(&format!("{model}: {e}"), 1));
            let glb = Glb::parse(&data).unwrap_or_else(|e| die(&e, 1));
            match check::run(model, &glb, &garment, &body, &poses) {
                Ok(v) => {
                    let s = serde_json::to_string_pretty(&v).unwrap();
                    if let Some(o) = flag(rest, "--out") {
                        std::fs::write(&o, &s).unwrap_or_else(|e| die(&format!("{o}: {e}"), 1));
                    }
                    println!("{s}");
                }
                Err(check::CheckError::Sanity(m)) => die(&m, 2),
                Err(check::CheckError::Fatal(m)) => die(&m, 1),
            }
        }
        "blend" => {
            let [input, output] = pos[..] else { die(usage, 1) };
            let dpath = flag(rest, "--deltas").unwrap_or_else(|| die(&format!("--deltas is required\n{usage}"), 1));
            let deltas = blend::parse_deltas(&read_json(&dpath)).unwrap_or_else(|e| die(&e, 1));
            let data = std::fs::read(input).unwrap_or_else(|e| die(&format!("{input}: {e}"), 1));
            let out = blend::run(&data, &garment, &deltas).unwrap_or_else(|e| die(&e, 1));
            std::fs::write(output, out).unwrap_or_else(|e| die(&format!("{output}: {e}"), 1));
        }
        _ => die(usage, 1),
    }
}

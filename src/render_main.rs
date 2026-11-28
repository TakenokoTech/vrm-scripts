use std::process::exit;
use vrm_pen::{glb::Glb, render};

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    exit(1)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [model, prefix] = &a[..] else { die("usage: vrm-render <model.vrm> <out_prefix>") };
    let data = std::fs::read(model).unwrap_or_else(|e| die(&format!("{model}: {e}")));
    let glb = Glb::parse(&data).unwrap_or_else(|e| die(&e));
    let m = render::load(&glb).unwrap_or_else(|e| die(&e));
    for (name, img) in render::render_all(&m).unwrap_or_else(|e| die(&e)) {
        let path = format!("{prefix}-{name}.png");
        img.save(&path).unwrap_or_else(|e| die(&format!("{path}: {e}")));
    }
}

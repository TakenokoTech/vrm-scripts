use std::path::Path;
use std::process::exit;
use vrm_pen::claypb;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: clay-pb file2pb <in.json> <out.pb>\n       clay-pb history2pb <in.jsonl> <out-dir>\n       clay-pb pb2json <in.pb> <out.json> [--entry]\n       clay-pb viewer ...   (not implemented: see CLAY-PROTOBUF-SPEC.md §7)";
    let p = |i: usize| a.get(i).map(Path::new).unwrap_or_else(|| { eprintln!("{usage}"); exit(1) });
    let r = match a.first().map(String::as_str) {
        Some("file2pb") => claypb::file2pb(p(1), p(2)).map(|u| report(&u)),
        Some("history2pb") => claypb::history2pb(p(1), p(2)).map(|(s, u)| {
            eprintln!("{} entries: {:?}", s.len(), s);
            report(&u)
        }),
        Some("pb2json") => claypb::pb2json(p(1), p(2), a.iter().any(|x| x == "--entry")),
        Some("viewer") => Err("viewer: not implemented (asset formats are not specified)".into()),
        _ => {
            eprintln!("{usage}");
            exit(1)
        }
    };
    if let Err(e) = r {
        eprintln!("error: {e}");
        exit(1)
    }
}

fn report(u: &std::collections::BTreeSet<String>) {
    if !u.is_empty() {
        eprintln!("warning: skipped unknown keys (§5.4 closed-set check failed): {u:?}");
    }
}

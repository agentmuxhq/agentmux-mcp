use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let p = entry.path();
        if p.is_dir() {
            collect_files(root, &p, out);
        } else if p.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                let web_path = rel.to_string_lossy().replace('\\', "/");
                out.push((web_path, fs::canonicalize(&p).unwrap_or(p)));
            }
        }
    }
}

fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let dest = out_dir.join("web_dist.rs");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let dist_dir = manifest_dir.join("../../dist");

    println!("cargo:rerun-if-changed=../../dist/index.html");

    let mut files = Vec::new();
    if dist_dir.join("index.html").is_file() {
        collect_files(&dist_dir, &dist_dir, &mut files);
        for (_, abs) in &files {
            println!("cargo:rerun-if-changed={}", abs.display());
        }
    }

    let mut f = fs::File::create(&dest).expect("create web_dist.rs");
    writeln!(f, "pub fn embedded_asset(path: &str) -> Option<&'static [u8]> {{").unwrap();
    writeln!(f, "    match path {{").unwrap();
    for (rel, abs) in &files {
        let rel_escaped = rel.escape_default().to_string();
        let abs_escaped = abs.to_string_lossy().escape_default().to_string();
        writeln!(f, "        \"{rel_escaped}\" => Some(include_bytes!(\"{abs_escaped}\")),").unwrap();
    }
    writeln!(f, "        _ => None,").unwrap();
    writeln!(f, "    }}").unwrap();
    writeln!(f, "}}").unwrap();
}

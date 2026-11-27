// Scans runtime/clj_rt.rs for the callable library functions (c_*, str_*,
// math_*, spec_*, gen_*, stest_*, async_*) so the code generator can check that a name exists before it
// emits a call to it.
use std::env;
use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=runtime/clj_rt.rs");
    let src = fs::read_to_string("runtime/clj_rt.rs").expect("read runtime");
    let mut names = Vec::new();
    for line in src.lines() {
        if let Some(rest) = line.strip_prefix("pub fn ") {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.starts_with("c_")
                || name.starts_with("str_")
                || name.starts_with("math_")
                || name.starts_with("spec_")
                || name.starts_with("gen_")
                || name.starts_with("async_")
                || name.starts_with("stest_") {
                names.push(name);
            }
        }
    }
    let mut out = String::from("pub const RT_FNS: &[&str] = &[\n");
    for n in &names {
        out.push_str(&format!("    {:?},\n", n));
    }
    out.push_str("];\n");
    let dir = env::var("OUT_DIR").expect("OUT_DIR");
    fs::write(Path::new(&dir).join("rt_fns.rs"), out).expect("write rt_fns.rs");

    // name -> function pointer, used by the macro interpreter.
    let mut table = String::from(
        "pub fn core_fn(name: &str) -> Option<fn(&[V]) -> V> {\n    match name {\n",
    );
    for n in &names {
        table.push_str(&format!("        {:?} => Some({}),\n", n, n));
    }
    table.push_str("        _ => None,\n    }\n}\n");
    fs::write(Path::new(&dir).join("rt_table.rs"), &table).expect("write rt_table.rs");

    let mut runtime = src;
    runtime.push_str("\nmod rt { pub use super::*; }\n");
    runtime.push_str(&table);
    for name in ["reader", "syntax", "desugar", "link", "macros", "dce"] {
        let path = format!("src/{name}.rs");
        println!("cargo:rerun-if-changed={path}");
        let module = fs::read_to_string(path).expect("read compiler module");
        runtime.push_str(&format!("\nmod {name} {{\n{module}\n}}\n"));
    }
    fs::write(Path::new(&dir).join("runtime.rs"), runtime).expect("write embedded runtime");
}

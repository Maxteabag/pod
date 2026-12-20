//! Generate the typed Slint adapters and the wire descriptors together.
//! The ABI is checked against all Slint sources by beauty-compiler.
use std::{collections::BTreeMap, fmt::Write};

fn ty(name: &str) -> &'static str {
    match name {
        "void" => "()",
        "bool" => "bool",
        "int" => "i32",
        "float" | "length" => "f32",
        "string" => "slint::SharedString",
        "MessageBlock" => "crate::MessageBlock",
        "ModuleJanitorDraft" => "crate::ModuleJanitorDraft",
        _ => panic!("missing command codec for {name}"),
    }
}

pub fn generate() {
    println!("cargo:rerun-if-changed=bindings.rs");
    println!("cargo:rerun-if-changed=src/control/callbacks.txt");
    let mut traits = BTreeMap::<_, (String, String)>::new();
    let mut output = String::from("pub(super) const CALLBACKS:&[(&str,&str,&str)]=&[\n");
    for (index, line) in include_str!("src/control/callbacks.txt")
        .lines()
        .enumerate()
    {
        let mut parts = line.split_whitespace();
        let owner = parts.next().unwrap();
        let name = parts.next().unwrap();
        let ret = ty(parts.next().unwrap());
        let params = parts.next().unwrap();
        let args = params.split(',').filter(|p| *p != "-").collect::<Vec<_>>();
        let types = args.iter().map(|p| ty(p)).collect::<Vec<_>>().join(",");
        let vars = (0..args.len())
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let unpack = args
            .iter()
            .enumerate()
            .map(|(i, p)| format!("<{} as Wire>::read(&_params[\"arg{i}\"])?,", ty(p)))
            .collect::<String>();
        let cat = owner.trim_end_matches("Bridge").to_ascii_lowercase();
        let id = format!("ui.{cat}.{name}");
        let description = format!("{owner} · {}", name.replace('_', " "));
        writeln!(output, "({id:?},{description:?},{params:?}),").unwrap();
        let (signatures, methods) = traits.entry(owner).or_default();
        let result = if ret == "()" {
            String::new()
        } else {
            format!("->{ret}")
        };
        let sig = format!("fn bind_{name}(&self, f:impl Fn({types}){result}+'static)");
        writeln!(signatures, "{sig};").unwrap();
        let tuple = if vars.is_empty() {
            String::new()
        } else {
            format!("{vars},")
        };
        writeln!(
            methods,
            "{sig} {{
            let run=register({index}, |_params|Ok(({unpack})),move |({tuple})|f({vars}));
            self.on_{name}(move |{vars}|run(({tuple})));
        }}"
        )
        .unwrap();
    }
    output.push_str("];\n");
    for (owner, (signatures, methods)) in traits {
        let lifetime = if owner.ends_with("Window") {
            ""
        } else {
            "<'_>"
        };
        writeln!(
            output,
            "pub(crate) trait Bind{owner} {{ {signatures} }}
        impl Bind{owner} for crate::{owner}{lifetime} {{ {methods} }}"
        )
        .unwrap();
    }
    std::fs::write(
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("commands.rs"),
        output,
    )
    .unwrap();
}

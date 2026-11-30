//! Parses a real d8-produced dex (bench/dex/plugin.dex, from src/plugin/Orchestrator.java) and
//! checks the class, its methods and their shape are read correctly (F10).

use std::path::PathBuf;

use javavm::dex::{Dex, ACC_NATIVE, ACC_STATIC};

fn plugin_dex() -> Option<Vec<u8>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bench/dex/plugin.dex");
    std::fs::read(path).ok()
}

#[test]
fn parses_orchestrator() {
    let Some(bytes) = plugin_dex() else {
        eprintln!("bench/dex/plugin.dex not built; skipped");
        return;
    };
    let dex = Dex::parse(&bytes).expect("parse");

    let class = dex
        .classes()
        .iter()
        .find(|c| dex.type_name(c.class_type).unwrap() == "Lplugin/Orchestrator;")
        .expect("Orchestrator class");

    // All three methods are static and declared `direct` (static/private/constructor).
    let by_name = |name: &str| {
        class
            .direct_methods
            .iter()
            .chain(&class.virtual_methods)
            .find(|m| dex.method_ref(m.id).unwrap().1 == name)
            .unwrap_or_else(|| panic!("method {name}"))
    };

    let do_command = by_name("doCommand");
    assert_eq!(do_command.access & ACC_NATIVE, ACC_NATIVE, "doCommand is native");
    assert!(do_command.code.is_none(), "a native method has no dex code");
    let (class_desc, name, proto) = dex.method_ref(do_command.id).unwrap();
    assert_eq!(class_desc, "Lplugin/Orchestrator;");
    assert_eq!(name, "doCommand");
    assert_eq!(dex.type_name(proto.return_type).unwrap(), "I");
    assert_eq!(proto.params.iter().map(|&p| dex.type_name(p).unwrap()).collect::<Vec<_>>(), vec!["I", "I"]);

    let sign = by_name("sign");
    assert_eq!(sign.access & ACC_STATIC, ACC_STATIC);
    let code = sign.code.as_ref().expect("sign has code");
    assert!(code.registers >= 1 && !code.insns.is_empty(), "sign has a non-empty code item");
    // (I)I: one incoming argument register.
    assert_eq!(code.ins, 1);

    let add = by_name("add");
    let code = add.code.as_ref().expect("add has code");
    assert_eq!(code.ins, 2, "add(int,int) takes two incoming registers");
}

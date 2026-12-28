//! `list` and `show`, run as a real program in a throwaway folder.
mod common;
use common::Pc;
use engine::changes::Changes;
use engine::receipt::{FORMAT, Receipt, Store};
use std::collections::BTreeMap;
use std::path::Path;

fn save(dir: &Path, name: &str) {
    let receipt = Receipt {
        format: FORMAT,
        name: name.into(),
        by: None,
        commands: vec!["install it".into()],
        started_ms: 1,
        finished_ms: 2,
        exit_code: Some(0),
        complete: true,
        recordings: Vec::new(),
        changes: Changes {
            unsure: vec![dir.join("home").join("x")],
            ..Changes::default()
        },
    };
    let store = Store {
        dir: dir.join("data"),
    };
    store.save(&receipt, &BTreeMap::new()).unwrap();
}

#[test]
fn list_and_show() {
    let pc = Pc::new();
    let dir = pc.dir.path();
    let list = pc.tool(&["list"]);
    assert_eq!(list.code, 0);
    assert!(list.out.contains("No receipts yet"), "{}", list.out);

    save(dir, "demo");
    assert!(pc.tool(&["list"]).out.contains("demo"));
    assert!(
        pc.tool(&["show", "demo"])
            .out
            .contains("Unsure    1 change")
    );
    assert!(pc.tool(&["show", "demo", "--full"]).out.contains("~/x"));

    let json =
        |args: &[&str]| -> serde_json::Value { serde_json::from_str(&pc.tool(args).out).unwrap() };
    assert_eq!(json(&["show", "demo", "--json"])["name"], "demo");
    assert_eq!(json(&["list", "--json"])[0]["name"], "demo");
}

#[test]
fn problems_are_explained() {
    let pc = Pc::new();
    let dir = pc.dir.path();
    let common::Said { code, out, err } = pc.tool(&["show", "nope"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains(r#"no receipt called "nope""#), "{err}");

    save(dir, "good");
    save(dir, "bad");
    std::fs::write(dir.join("data/receipts/bad/receipt.json"), "{").unwrap();
    let common::Said { code, out, err } = pc.tool(&["list"]);
    assert_eq!(code, 0);
    assert!(out.contains("good") && err.contains("bad"), "{out}{err}");
}

#[test]
fn owns_names_the_install() {
    let pc = Pc::new();
    let install = pc.installer("install", &["home/.demo/app"], &[], 0, 0);
    pc.tool(&["run", "--name", "demo", &install]);
    let path = pc.path("home/.demo/app");
    for path in [path.to_str().unwrap(), "~/.demo/app"] {
        let owns = pc.tool(&["owns", path]);
        assert_eq!(owns.code, 0, "{}", owns.err);
        assert!(
            owns.out.contains("demo") && owns.out.contains("just now"),
            "{}",
            owns.out
        );
    }
    let json: serde_json::Value =
        serde_json::from_str(&pc.tool(&["owns", "--json", "~/.demo/app"]).out).unwrap();
    assert_eq!(json["receipts"][0]["name"], "demo");
    assert_eq!(json["receipts"][0]["how"], "added");
}

#[test]
fn unknown_path_says_so() {
    let pc = Pc::new();
    let owns = pc.tool(&["owns", "~/.other"]);
    assert_eq!(owns.code, 1);
    assert!(
        owns.out.contains("No receipt mentions this."),
        "{}",
        owns.out
    );
}

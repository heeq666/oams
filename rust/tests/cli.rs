use std::io::Write;
use std::process::{Command, Output, Stdio};

fn check(input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_oams-descriptor"))
        .arg("check-structure")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn responds_once_per_document() {
    let output = check(concat!(
        "null\n",
        r#"{"schema_version":"0.2","interface_id":"test","name":"示例","org_unit_code":"DEMO","position_codes":["DEMO_LEAD"],"modules":[],"fields":[{"key":"name","label":"标题","type":"text","map_to":"title","aggregatable":true,"example":"样品"}],"status_map":{"完成":"done"},"rules":{},"meta":{"visibility":"department"}}"#,
        "\n",
    ));
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        b"[\"NOT_OBJECT\"]\n[[\"MODULE_NOT_WHITELISTED\",\"modules\"],[\"FIELD_UNMAPPED\",\"aggregate\"],[\"FIELD_UNMAPPED\",\"aggregate\"]]\n"
    );
}

#[test]
fn malformed_json_fails_the_command() {
    let output = check("null\n{\n");
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("第 2 行")
    );
}

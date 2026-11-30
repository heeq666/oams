use serde_json::Value;
use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    let rest: Vec<_> = args.collect();
    let mut lists = std::collections::HashMap::new();
    for pair in rest.chunks(2) {
        let [flag, values] = pair else {
            return Err("清单必须是 JSON 字符串数组".into());
        };
        if command.as_deref() != Some("check-structure")
            || !matches!(
                flag.as_str(),
                "--known-pages" | "--known-departments" | "--known-positions"
            )
            || lists.contains_key(flag.as_str())
        {
            return Err("未知或重复的清单选项".into());
        }
        lists.insert(flag.as_str(), serde_json::from_str::<Vec<String>>(values)?);
    }
    let collect = |flag| {
        lists
            .get(flag)
            .map(|values| values.iter().map(String::as_str).collect::<HashSet<_>>())
    };
    let (pages, departments, positions) = (
        collect("--known-pages"),
        collect("--known-departments"),
        collect("--known-positions"),
    );
    let check: Box<dyn Fn(&Value) -> Value> = match command.as_deref() {
        Some("check-structure") => Box::new(|doc| {
            Value::Array(oams_descriptor::check_structure_with_context(
                doc,
                oams_descriptor::ValidationContext {
                    pages: pages.as_ref(),
                    departments: departments.as_ref(),
                    positions: positions.as_ref(),
                },
            ))
        }),
        Some("check-review-stage") => Box::new(|input| {
            Value::Bool(oams_descriptor::review::needs_company_review(
                &input["descriptor"],
                input["cross_department"] == true,
            ))
        }),
        _ => return Err("用法：oams-descriptor <check-structure|check-review-stage>".into()),
    };
    let mut output = io::BufWriter::new(io::stdout().lock());
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let document = serde_json::from_str(&line?)
            .map_err(|error| format!("第 {} 行 JSON 无法解析：{error}", index + 1))?;
        serde_json::to_writer(&mut output, &check(&document))?;
        writeln!(output)?;
    }
    output.flush()?;
    Ok(())
}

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
    let mut lists = std::collections::HashMap::new();
    let mut allow_legacy_fields = false;
    let mut require_recorded_approval = false;
    while let Some(flag) = args.next() {
        if command.as_deref() == Some("check-structure")
            && flag == "--allow-legacy-fields"
            && !allow_legacy_fields
        {
            allow_legacy_fields = true;
            continue;
        }
        if command.as_deref() == Some("check-structure")
            && flag == "--require-recorded-approval"
            && !require_recorded_approval
        {
            require_recorded_approval = true;
            continue;
        }
        if command.as_deref() != Some("check-structure")
            || !matches!(
                flag.as_str(),
                "--known-pages" | "--known-departments" | "--known-positions" | "--known-employees"
            )
            || lists.contains_key(flag.as_str())
        {
            return Err("未知或重复的清单选项".into());
        }
        let values = args.next().ok_or("清单必须是 JSON 字符串数组")?;
        lists.insert(flag, serde_json::from_str::<Vec<String>>(&values)?);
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
    let employees = collect("--known-employees");
    let check: Box<dyn Fn(&Value) -> Value> = match command.as_deref() {
        Some("check-structure") => Box::new(|doc| {
            Value::Array(oams_descriptor::check_structure_with_context(
                doc,
                oams_descriptor::ValidationContext {
                    pages: pages.as_ref(),
                    departments: departments.as_ref(),
                    positions: positions.as_ref(),
                    allow_legacy_fields,
                    require_recorded_approval,
                    employees: employees.as_ref(),
                },
            ))
        }),
        Some("check-review-stage") => Box::new(|input| {
            Value::Bool(oams_descriptor::review::needs_company_review(
                &input["descriptor"],
                input["cross_department"] == true,
            ))
        }),
        Some("review-summary") => Box::new(|input| {
            let summary = oams_descriptor::review::summarize_revision(&input["old"], &input["new"]);
            serde_json::json!({"total": summary.total(), "headline": summary.headline()})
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

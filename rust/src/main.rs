use serde_json::Value;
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
    let check: fn(&Value) -> Value = match (command.as_deref(), args.next()) {
        (Some("check-structure"), None) => {
            |doc| Value::Array(oams_descriptor::check_structure(doc))
        }
        (Some("check-review-stage"), None) => |input| {
            Value::Bool(oams_descriptor::review::needs_company_review(
                &input["descriptor"],
                input["cross_department"] == true,
            ))
        },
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

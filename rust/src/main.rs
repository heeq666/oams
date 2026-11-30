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
    let known_page_slugs: Option<HashSet<_>> = match rest.as_slice() {
        [flag, slugs]
            if command.as_deref() == Some("check-structure") && flag == "--known-pages" =>
        {
            Some(
                serde_json::from_str::<Vec<String>>(slugs)?
                    .into_iter()
                    .collect(),
            )
        }
        [] => None,
        _ => {
            return Err(
                "已发布页面清单用法：check-structure --known-pages '[\"page-slug\"]'".into(),
            );
        }
    };
    let pages = known_page_slugs
        .as_ref()
        .map(|slugs| slugs.iter().map(String::as_str).collect());
    let check: Box<dyn Fn(&Value) -> Value> = match command.as_deref() {
        Some("check-structure") => Box::new(|doc| {
            Value::Array(oams_descriptor::check_structure_with_pages(
                doc,
                pages.as_ref(),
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

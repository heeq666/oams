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
    if std::env::args().skip(1).ne(["check-structure"]) {
        return Err("用法：oams-descriptor check-structure < 页面定义.jsonl".into());
    }
    let mut output = io::BufWriter::new(io::stdout().lock());
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let document = serde_json::from_str(&line?)
            .map_err(|error| format!("第 {} 行 JSON 无法解析：{error}", index + 1))?;
        serde_json::to_writer(&mut output, &oams_descriptor::check_structure(&document))?;
        writeln!(output)?;
    }
    output.flush()?;
    Ok(())
}

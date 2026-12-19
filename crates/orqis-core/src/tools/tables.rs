use crate::tools::filesystem::WorkspaceGuard;
use crate::traits::CoreError;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::fs;

pub const MAX_ROWS: usize = 200_000;

fn parse_number(s: &str) -> Option<f64> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned = trimmed
        .replace([',', '£', '$', '€'], "")
        .trim_end_matches('%')
        .to_string();
    cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn parse_csv_line(line: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(ch);
            }
        } else if ch == '"' && cur.is_empty() {
            in_quotes = true;
        } else if ch == delim {
            fields.push(cur);
            cur = String::new();
        } else {
            cur.push(ch);
        }
    }
    fields.push(cur);
    fields
}

fn parse_csv_records(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut cur_record = Vec::new();
    let mut cur_field = String::new();
    let mut chars = text.chars().peekable();
    let mut in_quotes = false;
    let mut field_started = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur_field.push(ch);
            }
        } else if ch == '"' && !field_started {
            in_quotes = true;
            field_started = true;
        } else if ch == delim {
            cur_record.push(std::mem::take(&mut cur_field));
            field_started = false;
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            cur_record.push(std::mem::take(&mut cur_field));
            records.push(std::mem::take(&mut cur_record));
            field_started = false;
        } else if ch == '\n' {
            cur_record.push(std::mem::take(&mut cur_field));
            records.push(std::mem::take(&mut cur_record));
            field_started = false;
        } else {
            cur_field.push(ch);
            field_started = true;
        }
    }

    if field_started || !cur_record.is_empty() {
        cur_record.push(cur_field);
        records.push(cur_record);
    }

    records
}

fn sniff_delimiter(head: &str, suffix: &str) -> char {
    let sample_lines: Vec<&str> = head
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .take(10)
        .collect();

    if sample_lines.is_empty() {
        return if suffix == ".tsv" { '\t' } else { ',' };
    }

    let candidates = [',', ';', '\t', '|'];
    let mut best: Option<(usize, char)> = None;

    for &delim in &candidates {
        let mut counts: HashMap<usize, usize> = HashMap::new();
        for line in &sample_lines {
            let cols = parse_csv_line(line, delim).len();
            *counts.entry(cols).or_insert(0) += 1;
        }
        // Check if a consistent column count > 1 dominates
        if let Some((&cols, &freq)) = counts.iter().max_by_key(|&(_, f)| f) {
            if cols > 1 && freq * 2 >= sample_lines.len() {
                let score = cols * 100 + freq;
                let better = match best {
                    None => true,
                    Some((b_score, _)) => score > b_score,
                };
                if better {
                    best = Some((score, delim));
                }
            }
        }
    }

    best.map(|(_, d)| d)
        .unwrap_or_else(|| if suffix == ".tsv" { '\t' } else { ',' })
}

pub fn inspect_table(
    guard: &WorkspaceGuard,
    path: &str,
    sample_rows: usize,
) -> Result<Value, CoreError> {
    let p = guard.resolve(path, false)?;
    if !p.is_file() {
        return Err(CoreError::Tool(format!("'{path}' does not exist")));
    }

    let suffix = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();

    if suffix == ".xlsx" || suffix == ".xls" {
        return Err(CoreError::Tool(
            "Excel files need run_python (pandas.read_excel); inspect_table reads CSV and TSV"
                .to_string(),
        ));
    }
    if !matches!(suffix.as_str(), ".csv" | ".tsv" | ".txt") {
        return Err(CoreError::Tool(
            "inspect_table reads .csv and .tsv files".to_string(),
        ));
    }

    let raw = fs::read(&p)?;
    let decoded = String::from_utf8_lossy(&raw);
    let text = decoded.strip_prefix('\u{feff}').unwrap_or(&decoded);

    let head: String = text.chars().take(8192).collect();
    let delim = sniff_delimiter(&head, &suffix);

    let mut records = parse_csv_records(text, delim).into_iter();
    let header = match records.next() {
        Some(h) if !h.is_empty() && !(h.len() == 1 && h[0].is_empty()) => h,
        _ => return Err(CoreError::Tool("The file is empty".to_string())),
    };

    let rows: Vec<Vec<String>> = records.take(MAX_ROWS).collect();
    let row_count = rows.len();

    let mut columns = Vec::with_capacity(header.len());
    for (c, name) in header.iter().enumerate() {
        let mut values: Vec<&str> = Vec::new();
        for r in &rows {
            if let Some(cell) = r.get(c) {
                if !cell.trim().is_empty() {
                    values.push(cell.as_str());
                }
            }
        }
        let non_empty = values.len();
        let missing = row_count.saturating_sub(non_empty);
        let nums: Vec<f64> = values.iter().filter_map(|v| parse_number(v)).collect();

        if !values.is_empty() && (nums.len() as f64) >= 0.9 * (values.len() as f64) {
            let min = nums.iter().copied().fold(f64::INFINITY, f64::min);
            let max = nums.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let sum: f64 = nums.iter().sum();
            let mean = sum / (nums.len() as f64);
            columns.push(json!({
                "name": name,
                "non_empty": non_empty,
                "missing": missing,
                "type": "number",
                "min": min,
                "max": max,
                "mean": round4(mean),
                "sum": round4(sum),
            }));
        } else {
            let distinct: BTreeSet<&str> = values.into_iter().collect();
            let examples: Vec<&str> = distinct.iter().copied().take(5).collect();
            columns.push(json!({
                "name": name,
                "non_empty": non_empty,
                "missing": missing,
                "type": "text",
                "distinct": distinct.len(),
                "examples": examples,
            }));
        }
    }

    let sample: Vec<Value> = rows
        .iter()
        .take(sample_rows)
        .map(|r| {
            let mut obj = Map::new();
            for (h, val) in header.iter().zip(r.iter()) {
                obj.insert(h.clone(), Value::String(val.clone()));
            }
            Value::Object(obj)
        })
        .collect();

    Ok(json!({
        "file": guard.display(&p),
        "rows": row_count,
        "rows_capped": row_count >= MAX_ROWS,
        "columns": columns,
        "sample": sample,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::filesystem::Root;
    use orqis_protocol::FolderMode;
    use tempfile_or_test_dir::*;

    mod tempfile_or_test_dir {
        use std::path::PathBuf;
        use uuid::Uuid;

        pub struct TempDir(pub PathBuf);
        impl TempDir {
            pub fn new() -> Self {
                let dir =
                    std::env::temp_dir().join(format!("orqis-tables-test-{}", Uuid::new_v4()));
                std::fs::create_dir_all(&dir).unwrap();
                Self(dir)
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn inspect_csv_numbers_and_text() {
        let tmp = TempDir::new();
        let work = tmp.0.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            work.join("sales.csv"),
            "region,revenue\nNorth,100\nSouth,80\nOnline,\n",
        )
        .unwrap();

        let guard = WorkspaceGuard::new(
            vec![Root::new(&work, FolderMode::Readwrite, "work", false)],
            tmp.0.join("snapshots"),
            true,
        );

        let res = inspect_table(&guard, "sales.csv", 5).unwrap();
        assert_eq!(res["rows"], 3);
        let cols = res["columns"].as_array().unwrap();
        assert_eq!(cols[0]["name"], "region");
        assert_eq!(cols[0]["type"], "text");
        assert_eq!(cols[0]["distinct"], 3);
        assert_eq!(cols[1]["name"], "revenue");
        assert_eq!(cols[1]["type"], "number");
        assert_eq!(cols[1]["sum"], 180.0);
        assert_eq!(cols[1]["missing"], 1);
    }
}

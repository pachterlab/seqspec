use super::{field_matches_region, is_concrete_dna, validate};
use crate::region::Region;
use anyhow::{bail, Context, Result};

pub(super) fn parse(region: &Region, candidate_lines: Vec<&str>) -> Result<Vec<String>> {
    let mut best_delimiter = None;
    let mut best_column_rows = 0usize;
    let mut best_width = 0usize;
    for delimiter in [',', '\t'] {
        let rows_with_columns = candidate_lines
            .iter()
            .filter(|line| line.contains(delimiter))
            .count();
        let width = candidate_lines
            .iter()
            .map(|line| line.split(delimiter).count())
            .max()
            .unwrap_or_default();
        if rows_with_columns > best_column_rows
            || (rows_with_columns == best_column_rows && width > best_width)
        {
            best_delimiter = Some(delimiter);
            best_column_rows = rows_with_columns;
            best_width = width;
        }
    }

    let delimiter = best_delimiter.context("onlist has no table delimiter")?;
    for line in &candidate_lines {
        for field in line.split(delimiter).map(str::trim) {
            if field.contains('"')
                && !(field.starts_with('"')
                    && field.ends_with('"')
                    && field.bytes().filter(|b| *b == b'"').count() == 2)
            {
                bail!("quoted delimiters and escaped quotes are not supported in onlist tables; provide a plain sequence column");
            }
        }
    }
    let rows = candidate_lines
        .iter()
        .map(|line| {
            line.split(delimiter)
                .map(normalize_cell)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let has_header = detect_header(region, &rows);
    let header = has_header.then(|| rows[0].clone());
    let data_rows = if has_header { &rows[1..] } else { &rows[..] };
    if data_rows.is_empty() {
        bail!(
            "onlist table for region '{}' has no data rows",
            region.region_id
        );
    }

    let mut column_match_counts = vec![0usize; best_width];
    for row in data_rows {
        for (idx, value) in row.iter().enumerate() {
            if field_matches_region(value, region) {
                column_match_counts[idx] += 1;
            }
        }
    }

    let selected = select_onlist_columns(region, header.as_deref(), &column_match_counts);
    let idx = match selected.as_slice() {
        [] => bail!("onlist table for region '{}' has no valid sequence column", region.region_id),
        [idx] => *idx,
        _ => bail!("onlist for region '{}' has multiple candidate sequence columns; provide a resource with one unambiguous sequence column", region.region_id),
    };
    data_rows
        .iter()
        .enumerate()
        .map(|(row_number, row)| {
            let value = row.get(idx).map(String::as_str).unwrap_or("");
            validate(value, region, Some(row_number + 1))?;
            Ok(value.to_ascii_uppercase())
        })
        .collect()
}
fn normalize_cell(value: &str) -> String {
    value.trim().trim_matches('"').to_string()
}

fn detect_header(region: &Region, rows: &[Vec<String>]) -> bool {
    if rows
        .first()
        .is_some_and(|row| row.iter().any(|value| is_concrete_dna(value)))
    {
        return false;
    }
    if rows.len() < 2 {
        return false;
    }
    let first_matches = rows[0]
        .iter()
        .filter(|value| field_matches_region(value, region))
        .count();
    let recognizable_header = rows[0].iter().any(|value| {
        region_header_score(region, value) > 0
            || matches!(
                value.to_ascii_lowercase().as_str(),
                "id" | "name" | "sequence" | "index"
            )
    });
    let subsequent_matches = rows[1..]
        .iter()
        .take(5)
        .map(|row| {
            row.iter()
                .filter(|value| field_matches_region(value, region))
                .count()
        })
        .sum::<usize>();

    first_matches == 0 && recognizable_header && subsequent_matches > 0
}

fn select_onlist_columns(
    region: &Region,
    header: Option<&[String]>,
    column_match_counts: &[usize],
) -> Vec<usize> {
    let candidate_columns = column_match_counts
        .iter()
        .enumerate()
        .filter_map(|(idx, count)| if *count > 0 { Some(idx) } else { None })
        .collect::<Vec<_>>();
    if candidate_columns.is_empty() {
        return Vec::new();
    }

    if let Some(header) = header {
        let mut best_score = i32::MIN;
        let mut best_columns = Vec::new();
        for (idx, name) in header.iter().enumerate() {
            let score = region_header_score(region, name);
            if score > best_score {
                best_score = score;
                best_columns.clear();
                best_columns.push(idx);
            } else if score == best_score {
                best_columns.push(idx);
            }
        }
        if best_score > 0 {
            return best_columns;
        }
    }

    candidate_columns
}

fn region_header_score(region: &Region, header: &str) -> i32 {
    let header = header.to_ascii_lowercase();
    let mut score = 0;

    if region.region_type.is_index5() {
        if header.contains("i5") || header.contains("index5") || header.contains("index 5") {
            score += 8;
        }
        if header.contains("index2") {
            score += 6;
        }
        if header.contains("i7") {
            score -= 8;
        }
    }
    if region.region_type.is_index7() {
        if header.contains("i7") || header.contains("index7") || header.contains("index 7") {
            score += 8;
        }
        if header.contains("index(") {
            score += 2;
        }
        if header.contains("i5") || header.contains("index2") {
            score -= 8;
        }
    }
    if region.region_type.is_cell_or_nucleus_barcode() {
        if header.contains("barcode") {
            score += 8;
        }
        if header.contains("cell") || header.contains("cb") {
            score += 4;
        }
    }
    if region.region_type.is_molecule_barcode() && header.contains("umi") {
        score += 8;
    }
    if region.region_type.has_term("RGN:measure:guide")
        && (header.contains("spacer")
            || header.contains("guide")
            || header.contains("grna")
            || header.contains("sgrna"))
    {
        score += 8;
    }

    for token in tokenize_region_metadata(region) {
        if token.len() > 1 && header.contains(&token) {
            score += 2;
        }
    }

    score
}

fn tokenize_region_metadata(region: &Region) -> Vec<String> {
    format!(
        "{} {} {}",
        region.region_id, region.name, region.region_type
    )
    .split(|c: char| !c.is_ascii_alphanumeric())
    .filter(|token| !token.is_empty())
    .map(|token| token.to_ascii_lowercase())
    .collect()
}

use crate::auth::RemoteAccess;
use crate::models::assay::Assay;
use crate::models::read::Read;
use crate::models::region::Region;
use crate::utils;
use clap::Args;
use indexmap::IndexMap;
use serde::Serialize;
use serde_yaml::Value;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Args)]
pub struct InfoArgs {
    #[clap(help = "Path or URL to sequencing specification YAML", required = true)]
    yaml: String,

    #[clap(
        short,
        long,
        help = "Object to display",
        value_name = "KEY",
        default_value = "meta",
        value_parser = ["modalities", "meta", "sequence_spec", "library_spec"]
    )]
    key: String,

    #[clap(
        short,
        long,
        help = "The output format",
        value_name = "FORMAT",
        default_value = "tab",
        value_parser = ["tab", "json"]
    )]
    format: String,

    #[clap(short, long, help = "Path to output file", value_name = "OUT")]
    output: Option<PathBuf>,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    auth_profile: Option<String>,
}

pub fn run_info(args: &InfoArgs) {
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    validate_info_args(args, &remote_access);
    let spec = utils::load_spec_source(&args.yaml, &remote_access).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });

    let mut result = render_info(&spec, &args.key, &args.format).unwrap_or_else(|err| {
        eprintln!("Cannot get info: {err}");
        std::process::exit(1);
    });
    if let Some(out) = &args.output {
        if args.format == "tab" {
            result.push('\n');
        }
        if let Err(err) = fs::write(out, result) {
            eprintln!("Cannot write info to '{}': {err}", out.display());
            std::process::exit(1);
        }
    } else {
        println!("{result}");
    }
}

fn validate_info_args(args: &InfoArgs, remote_access: &RemoteAccess) {
    if let Err(err) = utils::validate_source_exists(&args.yaml, remote_access) {
        eprintln!("{}", err);
        std::process::exit(1);
    }
    if let Some(out) = &args.output {
        if out.exists() && !out.is_file() {
            eprintln!("Output path exists but is not a file: {}", out.display());
            std::process::exit(1);
        }
    }
}

// The CLI needs leaf values. Python uses paths to call model_dump on the
// original leaf models, retaining their RegionType and SequenceType values.
pub(crate) fn library_groups<T>(
    spec: &Assay,
    mut project: impl FnMut(&Region, &[usize]) -> T,
) -> Result<IndexMap<String, Vec<T>>, String> {
    let mut groups = IndexMap::new();
    for modality in &spec.modalities {
        let root = spec.library_index(modality)?;
        let mut leaves = Vec::new();
        spec.library_spec[root].visit(&mut vec![root], &mut |region, path| {
            if region.regions.is_empty() {
                leaves.push(project(region, path));
            }
        });
        groups.insert(modality.clone(), leaves);
    }
    Ok(groups)
}

pub(crate) const NON_META: [&str; 3] = ["modalities", "sequence_spec", "library_spec"];

#[derive(Serialize)]
#[serde(untagged)]
enum InfoData {
    Modalities(Vec<String>),
    Meta(Value),
    SequenceSpec(Vec<Read>),
    LibrarySpec(IndexMap<String, Vec<Region>>),
}

fn seqspec_info(spec: &Assay, key: &str) -> Result<InfoData, String> {
    match key {
        "modalities" => Ok(InfoData::Modalities(spec.list_modalities())),
        "meta" => {
            // YAML mappings retain field order, including nested protocol/kit records.
            let mut data = serde_yaml::to_value(spec).map_err(|err| err.to_string())?;
            let fields = data.as_mapping_mut().ok_or("Expected an assay mapping")?;
            for field in NON_META {
                fields.shift_remove(field);
            }
            // The compatibility loader represents omitted lists as None.
            for field in [
                "sequence_protocol",
                "sequence_kit",
                "library_protocol",
                "library_kit",
            ] {
                if fields[field].is_null() {
                    fields[field] = Value::Sequence(Vec::new());
                }
            }
            Ok(InfoData::Meta(data))
        }
        "sequence_spec" => Ok(InfoData::SequenceSpec(spec.sequence_spec.clone())),
        "library_spec" => library_groups(spec, |r, _| r.clone()).map(InfoData::LibrarySpec),
        _ => Err(format!("Unsupported info key: {key}")),
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum InfoError {
    #[error("Missing info field: {0}")]
    Missing(&'static str),
    #[error("Expected {0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

fn field<'a>(record: &'a Value, name: &'static str) -> Result<&'a Value, InfoError> {
    record.get(name).ok_or(InfoError::Missing(name))
}

fn items(value: &Value) -> Result<&[Value], InfoError> {
    value
        .as_sequence()
        .map(Vec::as_slice)
        .ok_or(InfoError::Invalid("a list"))
}

fn fields(value: &Value) -> Result<&serde_yaml::Mapping, InfoError> {
    value.as_mapping().ok_or(InfoError::Invalid("a dictionary"))
}

// Strings in tab fields are literal. Inside protocol and kit lists Python
// wraps them in quotes, escaping the chosen quote and control characters.
fn quoted(text: &str) -> String {
    use std::fmt::Write;
    use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
    let q = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(q);
    for c in text.chars() {
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == q || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c != ' '
                && matches!(
                    c.general_category_group(),
                    GeneralCategoryGroup::Separator | GeneralCategoryGroup::Other
                ) =>
            {
                match c as u32 {
                    n @ 0..=0xff => write!(out, "\\x{n:02x}"),
                    n @ 0x100..=0xffff => write!(out, "\\u{n:04x}"),
                    n => write!(out, "\\U{n:08x}"),
                }
                .unwrap();
            }
            _ => out.push(c),
        }
    }
    out.push(q);
    out
}

fn cell(v: &Value) -> String {
    fn repr(value: &Value) -> String {
        match value {
            Value::String(s) => quoted(s),
            other => cell(other),
        }
    }
    match v {
        Value::Null => "None".into(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => n.to_string(),
        Value::Sequence(values) => format!(
            "[{}]",
            values.iter().map(repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Mapping(values) => {
            let pairs = values
                .iter()
                .map(|(k, v)| format!("{}: {}", repr(k), repr(v)));
            format!("{{{}}}", pairs.collect::<Vec<_>>().join(", "))
        }
        Value::Tagged(t) => cell(&t.value),
    }
}

fn format_read(read: &Value, show_offset: bool) -> Result<String, InfoError> {
    let files = field(read, "files")?;
    let ids = if files.is_null() {
        Vec::new()
    } else {
        items(files)?
            .iter()
            .map(|file| field(file, "file_id").map(cell))
            .collect::<Result<_, _>>()?
    };
    let mut row = [
        "modality",
        "read_id",
        "strand",
        "min_len",
        "max_len",
        "primer_id",
        "name",
    ]
    .into_iter()
    .map(|key| field(read, key).map(cell))
    .collect::<Result<Vec<_>, _>>()?;
    row.push(ids.join(","));
    if show_offset {
        row.push(read.get("offset").map(cell).unwrap_or_else(|| "0".into()));
    }
    Ok(row.join("\t"))
}

fn format_leaf(modality: &Value, region: &Value) -> Result<String, InfoError> {
    let onlist = field(region, "onlist")?;
    let file = if onlist.is_null() || onlist.as_mapping().is_some_and(|m| m.is_empty()) {
        "None".to_string()
    } else {
        cell(field(onlist, "filename")?)
    };
    let region_type = match field(region, "region_type")? {
        Value::Sequence(types) => types.iter().map(cell).collect::<Vec<_>>().join("+"),
        value => cell(value),
    };
    let mut row = vec![
        cell(modality),
        cell(field(region, "region_id")?),
        region_type,
    ];
    for key in ["name", "sequence_type", "sequence", "min_len", "max_len"] {
        row.push(cell(field(region, key)?));
    }
    row.push(file);
    Ok(row.join("\t"))
}

pub(crate) fn format_info(data: &Value, key: &str, fmt: &str) -> Result<String, InfoError> {
    match fmt {
        "json" => return Ok(utils::pretty_json(data)?),
        "tab" => {}
        _ => return Ok(String::new()),
    }
    let mut lines = Vec::new();
    match key {
        "modalities" => return Ok(items(data)?.iter().map(cell).collect::<Vec<_>>().join("\t")),
        "meta" => {
            return Ok(fields(data)?
                .values()
                .map(cell)
                .collect::<Vec<_>>()
                .join("\t"))
        }
        "sequence_spec" => {
            let reads = items(data)?;
            let show_offset = reads.iter().any(|read| read.get("offset").is_some());
            for read in reads {
                lines.push(format_read(read, show_offset)?);
            }
        }
        "library_spec" => {
            for (modality, regions) in fields(data)? {
                for region in items(regions)? {
                    lines.push(format_leaf(modality, region)?);
                }
            }
        }
        _ => return Err(InfoError::Invalid("a valid info key")),
    }
    Ok(lines.join("\n"))
}

fn render_info(spec: &Assay, key: &str, fmt: &str) -> Result<String, String> {
    let info = seqspec_info(spec, key)?;
    let data = serde_yaml::to_value(info).map_err(|err| err.to_string())?;
    format_info(&data, key, fmt).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::load_spec;

    fn dogma_spec() -> Assay {
        load_spec(&PathBuf::from("tests/fixtures/spec.yaml"))
    }

    #[test]
    fn invalid_library_fails_instead_of_omitting_a_modality() {
        let mut spec = dogma_spec();
        spec.library_spec.reverse();
        let err = render_info(&spec, "library_spec", "tab").unwrap_err();
        assert!(err.contains("does not correspond to modality 'protein'"));
        assert!(render_info(&spec, "sequence_spec", "tab").is_ok());
    }

    #[test]
    fn test_info_modalities() {
        let spec = dogma_spec();
        let info = seqspec_info(&spec, "modalities").unwrap();
        if let InfoData::Modalities(v) = info {
            assert!(v.contains(&"rna".to_string()));
            assert!(v.contains(&"atac".to_string()));
            assert_eq!(v.len(), 4);
        } else {
            panic!("Expected Modalities variant");
        }
    }

    #[test]
    fn test_info_meta() {
        let spec = dogma_spec();
        let info = seqspec_info(&spec, "meta").unwrap();
        if let InfoData::Meta(v) = info {
            let obj = v.as_mapping().unwrap();
            assert!(obj.contains_key("assay_id"));
            assert!(obj.contains_key("name"));
            assert_eq!(obj["assay_id"].as_str().unwrap(), "DOGMAseq-DIG");
        } else {
            panic!("Expected Meta variant");
        }
    }

    #[test]
    fn test_info_sequence_spec() {
        let spec = dogma_spec();
        let info = seqspec_info(&spec, "sequence_spec").unwrap();
        if let InfoData::SequenceSpec(reads) = info {
            assert_eq!(reads.len(), 9); // 2 RNA + 3 ATAC + 2 Protein + 2 Tag
            let rna_reads: Vec<_> = reads.iter().filter(|r| r.modality == "rna").collect();
            assert_eq!(rna_reads.len(), 2);
            let atac_reads: Vec<_> = reads.iter().filter(|r| r.modality == "atac").collect();
            assert_eq!(atac_reads.len(), 3);
        } else {
            panic!("Expected SequenceSpec variant");
        }
    }

    #[test]
    fn test_info_library_spec() {
        let spec = dogma_spec();
        let info = seqspec_info(&spec, "library_spec").unwrap();
        if let InfoData::LibrarySpec(map) = info {
            assert_eq!(map.len(), 4);
            assert_eq!(map["rna"].len(), 5); // 5 RNA leaf regions
            assert_eq!(map["rna"][0].region_id, "rna_truseq_read1");
        } else {
            panic!("Expected LibrarySpec variant");
        }
    }

    #[test]
    fn test_format_modalities_tab() {
        let spec = dogma_spec();
        let result = render_info(&spec, "modalities", "tab").unwrap();
        let parts: Vec<&str> = result.split('\t').collect();
        assert_eq!(parts.len(), 4);
        assert!(parts.contains(&"rna"));
        assert!(parts.contains(&"atac"));
        assert!(parts.contains(&"protein"));
        assert!(parts.contains(&"tag"));
    }

    #[test]
    fn test_format_meta_json() {
        let spec = dogma_spec();
        let result = render_info(&spec, "meta", "json").unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert!(parsed.is_object());
        assert_eq!(parsed["assay_id"].as_str().unwrap(), "DOGMAseq-DIG");
    }

    #[test]
    fn test_format_meta_tab() {
        let spec = dogma_spec();
        let result = render_info(&spec, "meta", "tab").unwrap();
        let parts: Vec<&str> = result.split('\t').collect();
        // Tab format includes: version, assay_id, name, doi, date, description, lib_struct, ...
        assert!(parts.len() >= 7);
        assert!(parts.contains(&"DOGMAseq-DIG")); // assay_id
        assert!(parts.contains(&"DOGMAseq-DIG")); // name too
    }

    #[test]
    fn test_format_sequence_spec_tab() {
        let spec = dogma_spec();
        let result = render_info(&spec, "sequence_spec", "tab").unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!(lines.len(), 9); // 9 reads total
                                    // First line should be an RNA read
        assert!(
            lines[0].starts_with("rna\t")
                || lines[0].starts_with("protein\t")
                || lines[0].starts_with("tag\t")
                || lines[0].starts_with("atac\t")
        );
        // Check that rna and atac both appear
        let rna_lines = lines.iter().filter(|l| l.starts_with("rna\t")).count();
        assert_eq!(rna_lines, 2);
        let atac_lines = lines.iter().filter(|l| l.starts_with("atac\t")).count();
        assert_eq!(atac_lines, 3);
    }

    #[test]
    fn test_format_sequence_spec_json() {
        let spec = dogma_spec();
        let result = render_info(&spec, "sequence_spec", "json").unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = parsed.as_array().unwrap();
        assert_eq!(arr.len(), 9);
    }

    #[test]
    fn test_format_library_spec_tab() {
        let spec = dogma_spec();
        let result = render_info(&spec, "library_spec", "tab").unwrap();
        let lines: Vec<&str> = result.lines().collect();
        // Count lines per modality
        let rna_lines = lines.iter().filter(|l| l.starts_with("rna\t")).count();
        assert_eq!(rna_lines, 5); // 5 RNA leaf regions
    }

    #[test]
    fn test_format_library_spec_json() {
        let spec = dogma_spec();
        let result = render_info(&spec, "library_spec", "json").unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        let obj = parsed.as_object().unwrap();
        assert_eq!(obj.len(), 4);
        assert_eq!(obj["rna"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn test_format_modalities_json() {
        let spec = dogma_spec();
        let result = render_info(&spec, "modalities", "json").unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = parsed.as_array().unwrap();
        assert_eq!(arr.len(), 4);
    }
}

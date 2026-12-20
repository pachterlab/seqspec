use crate::auth::RemoteAccess;
use crate::models::assay::Assay;
use crate::models::file::File;
use crate::models::onlist::Onlist;
use crate::utils::{self, full_path};
use clap::Args;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Args)]
pub struct FileArgs {
    #[clap(short, long, help = "Output file path", value_name = "OUT")]
    output: Option<PathBuf>,

    #[clap(help = "Path or URL to sequencing specification YAML", required = true)]
    yaml: String,

    #[clap(
        short,
        long,
        help = "IDs",
        value_name = "IDs",
        required = false,
        value_delimiter = ','
    )]
    ids: Option<Vec<String>>,

    #[clap(
        short,
        long,
        help = "Modality",
        value_name = "MODALITY",
        required = true
    )]
    modality: String,

    #[clap(
        short,
        long,
        help = "Selector",
        value_name = "SELECTOR",
        value_parser = ["read", "region", "file", "region-type"],
        default_value = "read"
    )]
    selector: String,

    #[clap(
        short = 'f',
        long,
        help = "Format",
        value_name = "FORMAT",
        value_parser = ["paired", "interleaved", "index", "list", "json"],
        default_value = "paired"
    )]
    format: String,

    #[clap(
        short,
        long,
        help = "Key",
        value_name = "KEY",
        value_parser = ["file_id", "filename", "filetype", "filesize", "url", "urltype", "md5", "all"],
        default_value = "file_id"
    )]
    key: String,

    #[clap(long, help = "Use full path for local urls", default_value = "false")]
    fullpath: bool,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    auth_profile: Option<String>,
}

pub fn run_file(args: &FileArgs) {
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    validate_file_args(args, &remote_access);
    let spec = utils::load_spec_source(&args.yaml, &remote_access).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    let files = ordered_files(&spec, &args.modality, &args.selector, args.ids.as_deref())
        .unwrap_or_else(|err| {
            eprintln!("{err}");
            std::process::exit(1);
        });
    if files.is_empty() {
        return;
    }

    // Resolve the specification, not its files: local URLs need not exist.
    let source = utils::local_source_path(&args.yaml).and_then(|p| p.canonicalize().ok());
    let base = source.as_deref().and_then(Path::parent);
    let result =
        format_files(&files, &args.format, &args.key, base, args.fullpath).unwrap_or_else(|err| {
            eprintln!("{err}");
            std::process::exit(1);
        });
    if let Some(output) = &args.output {
        if let Err(err) = fs::write(output, result) {
            eprintln!("{}: {err}", output.display());
            std::process::exit(1);
        }
    } else {
        println!("{result}");
    }
}

fn validate_file_args(args: &FileArgs, remote_access: &RemoteAccess) {
    if let Err(err) = utils::validate_source_exists(&args.yaml, remote_access) {
        eprintln!("{}", err);
        std::process::exit(1);
    }
    if args.selector == "region-type" && args.ids.as_ref().is_none_or(Vec::is_empty) {
        eprintln!("Selector 'region-type' requires --ids");
        std::process::exit(1);
    }
    if !["file_id", "filename", "url"].contains(&args.key.as_str())
        && ["paired", "interleaved", "index"].contains(&args.format.as_str())
    {
        eprintln!(
            "Format '{}' valid only with key 'file_id', 'filename', or 'url'",
            args.format
        );
        std::process::exit(1);
    }
}

pub fn seqspec_file(
    spec: &Assay,
    modality: &str,
    ids: Option<&Vec<String>>,
    selector: &str,
) -> HashMap<String, Vec<File>> {
    let ids = ids.filter(|ids| !ids.is_empty()).map(Vec::as_slice);
    ordered_files(spec, modality, selector, ids)
        .unwrap_or_default()
        .into_iter()
        .collect()
}

pub(crate) fn list_files_by_file_id(
    spec: &Assay,
    modality: &str,
    file_ids: &[String],
) -> FileColumns {
    ordered_files(spec, modality, "file", Some(file_ids)).unwrap_or_default()
}

pub(crate) type FileColumns = IndexMap<String, Vec<File>>;

fn ordered_files(
    spec: &Assay,
    modality: &str,
    selector: &str,
    ids: Option<&[String]>,
) -> Result<FileColumns, String> {
    Ok(grouped_files(spec, modality, selector, ids)?
        .into_iter()
        .map(|(id, entries)| {
            let files = entries
                .into_iter()
                .map(|entry| entry.to_file(spec))
                .collect();
            (id.to_owned(), files)
        })
        .collect())
}

/// An onlist is a file for the Rust CLI, but remains an Onlist in Python.
pub(crate) enum FileLocation {
    Read(usize, usize),
    Onlist(Vec<usize>),
}

impl FileLocation {
    fn onlist<'a>(spec: &'a Assay, path: &[usize]) -> &'a Onlist {
        spec.region_at(path)
            .onlist
            .as_ref()
            .expect("path to an onlist")
    }

    pub(crate) fn id<'a>(&self, spec: &'a Assay) -> &'a str {
        match self {
            Self::Read(i, j) => &spec.sequence_spec[*i].files[*j].file_id,
            Self::Onlist(path) => &Self::onlist(spec, path).file_id,
        }
    }

    pub(crate) fn to_file(&self, spec: &Assay) -> File {
        match self {
            Self::Read(i, j) => spec.sequence_spec[*i].files[*j].clone(),
            Self::Onlist(path) => Self::onlist(spec, path).clone().into(),
        }
    }
}

type Groups<'a> = IndexMap<&'a str, Vec<FileLocation>>;

/// Without a filter, "file" includes reads and onlists. File IDs and legacy
/// filenames, on the other hand, select read files only.
pub(crate) fn grouped_files<'a>(
    spec: &'a Assay,
    modality: &str,
    selector: &str,
    ids: Option<&[String]>,
) -> Result<Groups<'a>, String> {
    let ids = ids.map(|ids| ids.iter().map(String::as_str).collect::<HashSet<_>>());
    let mut files = Groups::new();
    if matches!(selector, "read" | "file") {
        let reads = spec
            .sequence_spec
            .iter()
            .enumerate()
            .filter(|(_, read)| read.modality == modality && !read.files.is_empty());
        // A filename may only match a token that is not a file ID in this modality.
        let mut aliases = HashSet::new();
        if let ("file", Some(ids)) = (selector, &ids) {
            aliases.clone_from(ids);
            for file in reads.clone().flat_map(|(_, read)| &read.files) {
                aliases.remove(file.file_id.as_str());
            }
        }
        for (i, read) in reads {
            let id = read.read_id.as_str();
            let locations = (0..read.files.len()).map(|j| FileLocation::Read(i, j));
            match &ids {
                None => {
                    // Unfiltered reads replace duplicate keys without moving them.
                    files.insert(id, locations.collect());
                }
                Some(ids) if selector == "file" => {
                    for (j, file) in read.files.iter().enumerate() {
                        if ids.contains(file.file_id.as_str())
                            || aliases.contains(file.filename.as_str())
                        {
                            files.entry(id).or_default().push(FileLocation::Read(i, j));
                        }
                    }
                }
                Some(ids) if ids.contains(id) => files.entry(id).or_default().extend(locations),
                _ => {}
            }
        }
    }

    if selector == "region"
        || (selector == "region-type" && ids.is_some())
        || (selector == "file" && ids.is_none())
    {
        let root = spec.library_index(modality)?;
        let mut onlists = Groups::new();
        let mut type_matches = HashMap::new();
        spec.library_spec[root].visit(&mut vec![root], &mut |region, path| {
            let id = region.region_id.as_str();
            let selected = match &ids {
                None => true,
                // Match the first region with this ID, even if only a later copy has an onlist.
                Some(ids) if selector == "region-type" => *type_matches
                    .entry(id)
                    .or_insert_with(|| ids.iter().any(|query| region.region_type.matches(query))),
                Some(ids) => ids.contains(id),
            };
            if selected && region.onlist.is_some() {
                onlists
                    .entry(id)
                    .or_default()
                    .push(FileLocation::Onlist(path.to_vec()));
            }
        });
        // Repeated onlists accumulate; their group replaces a read with the same ID.
        files.extend(onlists);
    }
    Ok(files)
}

const FILE_KEYS: [&str; 7] = [
    "file_id", "filename", "filetype", "filesize", "url", "urltype", "md5",
];

#[derive(Debug, thiserror::Error)]
pub(crate) enum FormatError {
    #[error("Paired file columns must have the same number of files. Use list or json to inspect all entries.")]
    UnequalColumns,
    #[error("Unknown file key: {0}")]
    UnknownKey(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

fn file_value(file: &File, key: &str, base: Option<&Path>) -> Result<Value, FormatError> {
    let value = match key {
        "file_id" => &file.file_id,
        "filename" => &file.filename,
        "filetype" => &file.filetype,
        "filesize" => return Ok(Value::from(file.filesize)),
        "url" if file.urltype == "local" => return Ok(Value::String(full_path(base, &file.url))),
        "url" => &file.url,
        "urltype" => &file.urltype,
        "md5" => &file.md5,
        _ => return Err(FormatError::UnknownKey(key.to_owned())),
    };
    Ok(Value::String(value.clone()))
}

fn text_value(value: Value) -> String {
    match value {
        Value::String(s) => s,
        n => n.to_string(),
    }
}

pub(crate) fn format_files(
    files: &FileColumns,
    fmt: &str,
    key: &str,
    spec_base: Option<&Path>,
    fullpath: bool,
) -> Result<String, FormatError> {
    let min = files.values().map(Vec::len).min().unwrap_or(0);
    let max = files.values().map(Vec::len).max().unwrap_or(0);
    if matches!(fmt, "paired" | "interleaved" | "index") && min != max {
        return Err(FormatError::UnequalColumns);
    }
    // The public format_list_files(..., "list") zips columns to the shortest
    // one. CLI "list" and "json" are metadata formats and keep every file.
    let lanes = if fmt == "plain-list" { min } else { max };
    let base = if fullpath && fmt != "list" {
        spec_base
    } else {
        None
    };
    let mut lines = Vec::new();
    let mut records = Vec::new();
    for lane in 0..lanes {
        let mut row = Vec::new();
        for (id, column) in files {
            let Some(file) = column.get(lane) else {
                continue;
            };
            match fmt {
                "json" | "list" => {
                    let keys = if key == "all" {
                        &FILE_KEYS[..]
                    } else {
                        &["file_id", key][..]
                    };
                    let fields = keys.iter().map(|&k| Ok((k, file_value(file, k, base)?)));
                    if fmt == "json" {
                        records.push(fields.collect::<Result<IndexMap<_, _>, FormatError>>()?);
                    } else {
                        let mut cells = vec![id.clone()];
                        for pair in fields {
                            cells.push(text_value(pair?.1));
                        }
                        lines.push(cells.join("\t"));
                    }
                }
                _ => row.push(text_value(file_value(file, key, base)?)),
            }
        }
        match fmt {
            "paired" => lines.push(row.join("\t")),
            "interleaved" | "plain-list" | "index" => lines.extend(row),
            _ => {}
        }
    }
    match fmt {
        "json" => Ok(utils::pretty_json(&records)?),
        "index" => Ok(lines.join(",")),
        _ => Ok(lines.join("\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::load_spec;

    fn dogma_spec() -> Assay {
        load_spec(&PathBuf::from("tests/fixtures/spec.yaml"))
    }

    #[test]
    fn test_seqspec_file_read_selector() {
        let spec = dogma_spec();
        let files = seqspec_file(&spec, "rna", None, "read");
        assert!(!files.is_empty());
        // Each key should be a read_id
        for (read_id, file_list) in &files {
            assert!(!read_id.is_empty());
            assert!(!file_list.is_empty());
        }
    }

    #[test]
    fn test_seqspec_file_region_selector() {
        let spec = dogma_spec();
        let files = seqspec_file(&spec, "rna", None, "region");
        // Region files come from onlists, which the rna modality should have
        assert!(!files.is_empty());
    }

    #[test]
    fn test_seqspec_file_all_selector() {
        let spec = dogma_spec();
        let all_files = seqspec_file(&spec, "rna", None, "file");
        let read_files = seqspec_file(&spec, "rna", None, "read");
        let region_files = seqspec_file(&spec, "rna", None, "region");
        // "file" selector returns union of read and region files
        assert!(all_files.len() >= read_files.len());
        assert!(all_files.len() >= region_files.len());
    }

    #[test]
    fn test_seqspec_file_by_read_id() {
        let spec = dogma_spec();
        let rna_reads = spec.get_seqspec("rna");
        let read_id = rna_reads[0].read_id.clone();
        let ids = vec![read_id.clone()];
        let files = seqspec_file(&spec, "rna", Some(&ids), "read");
        assert!(files.contains_key(&read_id));
    }

    #[test]
    fn test_full_path() {
        let spec_fn = PathBuf::from("/data/specs/spec.yaml");
        let url = "barcodes.txt".to_string();
        let result = full_path(spec_fn.parent(), &url);
        assert_eq!(result, "/data/specs/barcodes.txt");
        assert_eq!(full_path(spec_fn.parent(), ""), "/data/specs");
        #[cfg(unix)]
        assert_eq!(full_path(spec_fn.parent(), "//host///file"), "//host/file");
    }

    #[test]
    fn test_metadata_uses_region_order_and_numeric_sizes() {
        let mut spec = load_spec(Path::new("tests/fixtures/onlist_read_clip/spec.yaml"));
        spec.library_spec[0].regions.reverse();
        let columns = ordered_files(&spec, "rna", "region", None).unwrap();
        assert_eq!(
            format_files(&columns, "list", "file_id", None, false).unwrap(),
            "barcode_b\tbarcode_b.txt\tbarcode_b.txt\nbarcode_a\tbarcode_a.txt\tbarcode_a.txt"
        );
        let json = format_files(&columns, "json", "filesize", None, false).unwrap();
        let values: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(values[0]["file_id"], "barcode_b.txt");
        assert_eq!(values[0]["filesize"], 0);
    }

    #[test]
    fn test_resolve_local_only() {
        let mut file = dogma_spec().get_seqspec("rna")[0].files[0].clone();
        let base = Some(Path::new("/data/specs"));
        file.urltype = "local".into();
        file.url = "./reads//file.txt".into();
        assert_eq!(
            file_value(&file, "url", base).unwrap(),
            "/data/specs/reads/file.txt"
        );
        file.urltype = "http".into();
        file.url = "http://example.com/file.txt".into();
        assert_eq!(file_value(&file, "url", base).unwrap(), file.url);
    }

    #[test]
    fn test_format_list_files_paired_uses_row_major_order() {
        let mut files = FileColumns::new();
        files.insert(
            "rna_R1".to_string(),
            vec![
                File::new(
                    "r1_a".into(),
                    "r1_a.fastq.gz".into(),
                    "fastq".into(),
                    0,
                    "r1_a.fastq.gz".into(),
                    "local".into(),
                    "".into(),
                ),
                File::new(
                    "r1_b".into(),
                    "r1_b.fastq.gz".into(),
                    "fastq".into(),
                    0,
                    "r1_b.fastq.gz".into(),
                    "local".into(),
                    "".into(),
                ),
            ],
        );
        files.insert(
            "rna_R2".to_string(),
            vec![
                File::new(
                    "r2_a".into(),
                    "r2_a.fastq.gz".into(),
                    "fastq".into(),
                    0,
                    "r2_a.fastq.gz".into(),
                    "local".into(),
                    "".into(),
                ),
                File::new(
                    "r2_b".into(),
                    "r2_b.fastq.gz".into(),
                    "fastq".into(),
                    0,
                    "r2_b.fastq.gz".into(),
                    "local".into(),
                    "".into(),
                ),
            ],
        );

        let rendered =
            format_files(&files, "paired", "filename", Some(Path::new(".")), false).unwrap();
        assert_eq!(
            rendered,
            "r1_a.fastq.gz\tr2_a.fastq.gz\nr1_b.fastq.gz\tr2_b.fastq.gz"
        );
    }

    #[test]
    fn test_format_list_files_metadata_keeps_raw_local_url() {
        let mut files = FileColumns::new();
        files.insert(
            "rna_R1".to_string(),
            vec![File::new(
                "r1".into(),
                "r1.fastq.gz".into(),
                "fastq".into(),
                0,
                "relative/r1.fastq.gz".into(),
                "local".into(),
                "".into(),
            )],
        );

        let rendered = format_files(&files, "list", "url", Some(Path::new("/tmp")), true).unwrap();
        assert_eq!(rendered, "rna_R1\tr1\trelative/r1.fastq.gz");
    }
}

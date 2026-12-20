use crate::auth::RemoteAccess;
use crate::seqspec_file::{grouped_files, FileLocation};
use crate::utils;
use std::fs;
use std::io::Write;

use crate::models::assay::Assay;
use crate::models::file::File;
use crate::models::read::Read;
use crate::models::region::Region;
use clap::Args;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Args)]
pub struct FindArgs {
    #[clap(short, long, help = "Output file path", value_name = "OUT")]
    pub output: Option<PathBuf>,

    #[clap(help = "Path or URL to sequencing specification YAML", required = true)]
    pub yaml: String,

    #[clap(
        short,
        long,
        help = "Selector",
        value_name = "SELECTOR",
        default_value = "region",
        value_parser = ["read", "region", "file", "region-type"]
    )]
    pub selector: String,

    #[clap(long, hide = true)]
    pub rtype: bool,

    #[clap(
        short,
        long,
        help = "Modality",
        value_name = "MODALITY",
        required = true
    )]
    pub modality: String,

    #[clap(short, long, help = "ID", value_name = "ID")]
    pub id: Option<String>,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    pub auth_profile: Option<String>,
}

pub fn validate_find_args(args: &FindArgs, remote_access: &RemoteAccess) {
    if let Err(err) = utils::validate_source_exists(&args.yaml, remote_access) {
        eprintln!("{}", err);
        std::process::exit(1);
    }
    if args.selector.is_empty() {
        eprintln!("Please use `seqspec find -h` for help.");
        std::process::exit(1);
    }
}

pub fn run_find(args: &FindArgs) {
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    validate_find_args(args, &remote_access);
    let spec = utils::load_spec_source(&args.yaml, &remote_access).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });

    let found = try_seqspec_find(&spec, &args.selector, &args.modality, args.id.as_deref())
        .unwrap_or_else(|err| {
            eprintln!("{err}");
            std::process::exit(1);
        });
    let yaml_str = match found {
        FindResult::Reads(v) => serde_yaml::to_string(&v).unwrap(),
        FindResult::Regions(v) => serde_yaml::to_string(&v).unwrap(),
        FindResult::Files(v) => serde_yaml::to_string(&v).unwrap(),
    };
    // write to output
    if let Some(output) = &args.output {
        let mut file = fs::File::create(output).unwrap();
        writeln!(file, "{}", yaml_str).unwrap();
    } else {
        println!("{}", yaml_str);
    }
}

/// Indices are relative to the input assay, not to a filtered list of reads.
pub(crate) enum FindLocations {
    Reads(Vec<usize>),
    Regions(Vec<Vec<usize>>),
    Files(Vec<FileLocation>),
}

pub(crate) fn find_locations(
    spec: &Assay,
    selector: &str,
    modality: &str,
    id: Option<&str>,
) -> Result<FindLocations, String> {
    match selector {
        "read" => Ok(FindLocations::Reads(
            spec.sequence_spec
                .iter()
                .enumerate()
                .filter(|(_, read)| read.modality == modality && Some(read.read_id.as_str()) == id)
                .map(|(i, _)| i)
                .collect(),
        )),
        "region" | "region-type" => {
            let mut paths = Vec::new();
            if let Some(id) = id {
                let root = spec.library_index(modality)?;
                spec.library_spec[root].visit(&mut vec![root], &mut |region, path| {
                    let matches = if selector == "region" {
                        region.region_id == id
                    } else {
                        region.region_type.matches(id)
                    };
                    if matches {
                        paths.push(path.to_vec());
                    }
                });
            }
            Ok(FindLocations::Regions(paths))
        }
        "file" => {
            let files = match id {
                None => Vec::new(),
                Some(id) => grouped_files(spec, modality, "file", None)?
                    .into_values()
                    .flatten()
                    .filter(|f| f.id(spec) == id)
                    .collect(),
            };
            Ok(FindLocations::Files(files))
        }
        _ => Err(format!("Invalid selector: {selector}")),
    }
}

pub fn find_by_region_type(spec: &Assay, modality: &str, region_type: &str) -> Vec<Region> {
    match seqspec_find(spec, "region-type", modality, Some(region_type)) {
        FindResult::Regions(regions) => regions,
        _ => unreachable!(),
    }
}

pub fn find_by_region_id(spec: &Assay, modality: &str, region_id: &str) -> Vec<Region> {
    match seqspec_find(spec, "region", modality, Some(region_id)) {
        FindResult::Regions(regions) => regions,
        _ => unreachable!(),
    }
}

pub fn find_by_file_id(spec: &Assay, modality: &str, file_id: &str) -> Vec<File> {
    match seqspec_find(spec, "file", modality, Some(file_id)) {
        FindResult::Files(files) => files,
        _ => unreachable!(),
    }
}

pub fn find_by_read_id(spec: &Assay, modality: &str, read_id: &str) -> Vec<Read> {
    match seqspec_find(spec, "read", modality, Some(read_id)) {
        FindResult::Reads(reads) => reads,
        _ => unreachable!(),
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FindResult {
    Regions(Vec<Region>),
    Reads(Vec<Read>),
    Files(Vec<File>),
}

pub fn try_seqspec_find(
    spec: &Assay,
    selector: &str,
    modality: &str,
    id: Option<&str>,
) -> Result<FindResult, String> {
    Ok(match find_locations(spec, selector, modality, id)? {
        FindLocations::Reads(indices) => FindResult::Reads(
            indices
                .into_iter()
                .map(|i| spec.sequence_spec[i].clone())
                .collect(),
        ),
        FindLocations::Regions(paths) => FindResult::Regions(
            paths
                .into_iter()
                .map(|path| spec.region_at(&path).clone())
                .collect(),
        ),
        FindLocations::Files(files) => {
            FindResult::Files(files.into_iter().map(|entry| entry.to_file(spec)).collect())
        }
    })
}

pub fn seqspec_find(spec: &Assay, selector: &str, modality: &str, id: Option<&str>) -> FindResult {
    try_seqspec_find(spec, selector, modality, id).unwrap_or_else(|_| match selector {
        "read" => FindResult::Reads(Vec::new()),
        "file" => FindResult::Files(Vec::new()),
        _ => FindResult::Regions(Vec::new()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::load_spec;
    use std::path::PathBuf;

    fn dogma_spec() -> Assay {
        load_spec(&PathBuf::from("tests/fixtures/spec.yaml"))
    }

    #[test]
    fn repeated_file_ids_keep_document_order() {
        let mut spec = load_spec(&PathBuf::from("tests/fixtures/onlist_read_clip/spec.yaml"));
        spec.sequence_spec[0].files[0].file_id = "shared".into();
        for region in &mut spec.library_spec[0].regions {
            if let Some(onlist) = &mut region.onlist {
                onlist.file_id = "shared".into();
            }
        }
        let matches = find_by_file_id(&spec, "rna", "shared");
        let filenames: Vec<_> = matches.iter().map(|f| f.filename.as_str()).collect();
        assert_eq!(
            filenames,
            ["rna_read.fastq.gz", "barcode_a.txt", "barcode_b.txt"]
        );
    }

    #[test]
    fn invalid_queries_do_not_panic() {
        let spec = dogma_spec();
        for selector in ["region", "region-type", "file"] {
            assert!(try_seqspec_find(&spec, selector, "missing", None).is_ok());
            assert_eq!(
                try_seqspec_find(&spec, selector, "missing", Some("x")).unwrap_err(),
                "Modality 'missing' does not exist"
            );
        }
        assert!(try_seqspec_find(&spec, "unknown", "rna", Some("x")).is_err());
        assert!(find_by_region_type(&spec, "missing", "barcode").is_empty());
        assert!(find_by_file_id(&spec, "missing", "x").is_empty());
    }

    #[test]
    fn test_find_by_region_type() {
        let spec = dogma_spec();
        let barcodes = find_by_region_type(&spec, "rna", "barcode");
        assert_eq!(barcodes.len(), 1);
        assert_eq!(barcodes[0].region_id, "rna_cell_bc");
        assert_eq!(barcodes[0].region_type, "barcode");
    }

    #[test]
    fn test_find_by_region_id() {
        let spec = dogma_spec();
        let found = find_by_region_id(&spec, "rna", "rna_cell_bc");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].region_id, "rna_cell_bc");
        assert_eq!(found[0].min_len, 16);
    }

    #[test]
    fn test_find_by_read_id() {
        let spec = dogma_spec();
        let found = find_by_read_id(&spec, "rna", "rna_R1");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].read_id, "rna_R1");
        assert_eq!(found[0].strand, "pos");
        assert_eq!(found[0].max_len, 28);
    }

    #[test]
    fn test_find_by_file_id() {
        let spec = dogma_spec();
        let rna_reads = spec.get_seqspec("rna");
        let file_id = &rna_reads[0].files[0].file_id;
        let found = find_by_file_id(&spec, "rna", file_id);
        assert_eq!(found.len(), 1);
        assert_eq!(&found[0].file_id, file_id);
    }

    #[test]
    fn test_find_by_file_id_includes_region_onlists() {
        let spec = dogma_spec();
        let found = find_by_file_id(&spec, "rna", "RNA-737K-arc-v1.txt");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].filename, "RNA-737K-arc-v1.txt");
    }

    #[test]
    fn test_find_no_results() {
        let spec = dogma_spec();
        let found = find_by_region_id(&spec, "rna", "nonexistent_region_id");
        assert!(found.is_empty());

        let found = find_by_read_id(&spec, "rna", "nonexistent_read");
        assert!(found.is_empty());
    }

    #[test]
    fn test_seqspec_find_dispatches() {
        let spec = dogma_spec();
        let result = seqspec_find(&spec, "region-type", "rna", Some("barcode"));
        match result {
            FindResult::Regions(v) => {
                assert_eq!(v.len(), 1);
                assert_eq!(v[0].region_id, "rna_cell_bc");
            }
            _ => panic!("Expected Regions variant"),
        }

        let result = seqspec_find(&spec, "read", "rna", Some("rna_R1"));
        match result {
            FindResult::Reads(v) => {
                assert_eq!(v.len(), 1);
                assert_eq!(v[0].read_id, "rna_R1");
            }
            _ => panic!("Expected Reads variant"),
        }
    }

    #[test]
    fn test_seqspec_find_returns_empty_without_id() {
        let spec = dogma_spec();
        let result = seqspec_find(&spec, "region", "rna", None);
        match result {
            FindResult::Regions(v) => assert!(v.is_empty()),
            _ => panic!("Expected Regions variant"),
        }
    }
}

use crate::models::assay::Assay;
use crate::models::file::File;
use crate::models::read::Read;
use crate::models::region::Region;
use crate::models::region_type::RegionTypeValue;
use crate::utils;
use clap::Args;
use serde::Deserialize;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

#[derive(Debug, Args)]
pub struct InsertArgs {
    #[clap(
        short,
        long,
        help = "Target modality",
        value_name = "MODALITY",
        required = true
    )]
    modality: String,

    #[clap(
        short,
        long,
        help = "Section to insert into",
        value_name = "SELECTOR",
        value_parser = ["region", "read"],
        required = true
    )]
    selector: String,

    #[clap(
        short,
        long,
        help = "Path or inline JSON (expects array of objects)",
        value_name = "IN",
        required = true
    )]
    resource: String,

    #[clap(long, help = "Insert after ID (region or read)")]
    after: Option<String>,

    #[clap(help = "Draft spec to modify", required = true)]
    yaml: PathBuf,

    #[clap(
        short,
        long,
        help = "Write updated spec (default stdout)",
        value_name = "OUT"
    )]
    output: Option<PathBuf>,
}

pub fn run_insert(args: &InsertArgs) {
    validate_insert_args(args);
    let mut spec = utils::load_spec_path(&args.yaml).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });

    let payload = parse_resource(&args.resource);
    match args.selector.as_str() {
        "read" => {
            let reads = load_reads_from_value(&payload, &args.modality).unwrap_or_else(|err| {
                eprintln!("{err}");
                std::process::exit(1);
            });
            spec = seqspec_insert_reads(spec, &args.modality, reads, args.after.as_deref())
                .unwrap_or_else(|err| {
                    eprintln!("{err}");
                    std::process::exit(1);
                });
        }
        "region" => {
            let regions = load_regions_from_value(&payload);
            spec = seqspec_insert_regions(spec, &args.modality, regions, args.after.as_deref())
                .unwrap_or_else(|err| {
                    eprintln!("{err}");
                    std::process::exit(1);
                });
        }
        _ => {}
    }

    spec.update_spec();
    let bytes = spec.to_bytes().unwrap();
    if let Some(out) = &args.output {
        let mut f = fs::File::create(out).unwrap();
        f.write_all(&bytes).unwrap();
    } else {
        println!("{}", String::from_utf8_lossy(&bytes));
    }
}

fn validate_insert_args(args: &InsertArgs) {
    if args.selector == "region" && matches!(args.after.as_deref(), Some("")) {
        eprintln!("Invalid --after value");
        std::process::exit(1);
    }
    if !args.yaml.exists() {
        eprintln!("Spec file not found: {}", args.yaml.display());
        std::process::exit(1);
    }
}

fn parse_resource(resource: &str) -> Value {
    let payload = match PathBuf::from(resource) {
        path if path.exists() => fs::read_to_string(path).expect("failed to read --resource file"),
        _ => resource.to_string(),
    };

    serde_json::from_str(&payload)
        .or_else(|_| serde_yaml::from_str(&payload))
        .expect("--resource must be inline JSON/YAML or a JSON/YAML file")
}

#[derive(Debug, Deserialize, Clone)]
struct FileInput {
    file_id: Option<String>,
    filename: Option<String>,
    filetype: Option<String>,
    filesize: Option<i64>,
    url: Option<String>,
    urltype: Option<String>,
    md5: Option<String>,
}

impl FileInput {
    fn to_file(&self) -> File {
        let id = self
            .file_id
            .clone()
            .or_else(|| self.filename.clone())
            .unwrap_or_default();
        File::new(
            id,
            self.filename.clone().unwrap_or_default(),
            self.filetype.clone().unwrap_or_default(),
            self.filesize.unwrap_or(0),
            self.url.clone().unwrap_or_default(),
            self.urltype.clone().unwrap_or_default(),
            self.md5.clone().unwrap_or_default(),
        )
    }
}

#[derive(Debug, Deserialize, Clone)]
struct ReadInput {
    read_id: Option<String>,
    name: Option<String>,
    primer_id: Option<String>,
    #[serde(default, deserialize_with = "crate::read::deserialize_offset")]
    offset: i64,
    min_len: Option<i64>,
    max_len: Option<i64>,
    strand: Option<String>,
    files: Option<Vec<FileInput>>,
}

impl ReadInput {
    fn to_read(&self, modality: &str) -> Option<Read> {
        let read_id = self.read_id.clone()?;
        let name = self.name.clone().unwrap_or_else(|| read_id.clone());
        let files = self
            .files
            .as_ref()
            .map(|v| v.iter().map(|f| f.to_file()).collect())
            .unwrap_or_default();
        let mut read = Read::new(
            read_id,
            name,
            modality.to_string(),
            self.primer_id.clone().unwrap_or_default(),
            self.min_len.unwrap_or(0),
            self.max_len.unwrap_or(0),
            self.strand.clone().unwrap_or_else(|| "pos".to_string()),
            files,
        );
        read.offset = self.offset;
        Some(read)
    }
}

#[derive(Debug, Deserialize, Clone)]
struct RegionInput {
    region_id: Option<String>,
    region_type: Option<RegionTypeValue>,
    name: Option<String>,
    sequence_type: Option<String>,
    sequence: Option<String>,
    min_len: Option<i64>,
    max_len: Option<i64>,
    onlist: Option<crate::compat::CompatOnlist>,
    regions: Option<Vec<RegionInput>>, // allow nested
}

impl RegionInput {
    fn to_region(&self) -> Option<Region> {
        let region_id = self.region_id.clone()?;
        let name = self.name.clone().unwrap_or_else(|| region_id.clone());
        let children: Vec<Region> = self
            .regions
            .as_ref()
            .map(|v| v.iter().filter_map(|c| c.to_region()).collect())
            .unwrap_or_default();
        Some(Region::new_with_region_type_value(
            region_id,
            self.region_type
                .clone()
                .unwrap_or_else(|| RegionTypeValue::from("")),
            name,
            self.sequence_type.clone().unwrap_or_default(),
            self.sequence.clone().unwrap_or_default(),
            self.min_len.unwrap_or(0),
            self.max_len.unwrap_or(0),
            self.onlist
                .clone()
                .map(crate::compat::CompatOnlist::into_onlist),
            children,
        ))
    }
}

fn load_reads_from_value(val: &Value, modality: &str) -> Result<Vec<Read>, String> {
    let message = "--resource must be an array of reads or a mapping with key 'reads'";
    let arr = match val {
        Value::Array(items) => items,
        Value::Object(map) => map.get("reads").and_then(Value::as_array).ok_or(message)?,
        _ => return Err(message.into()),
    };
    let mut out: Vec<Read> = Vec::new();
    for item in arr {
        let ri: ReadInput = serde_json::from_value(item.clone())
            .map_err(|err| format!("Invalid read object: {err}"))?;
        if let Some(r) = ri.to_read(modality) {
            out.push(r);
        }
    }
    Ok(out)
}

fn load_regions_from_value(val: &Value) -> Vec<Region> {
    let arr: &[Value] = match val {
        Value::Array(items) => items,
        // A joined region also has a "regions" field; it is not a list wrapper.
        Value::Object(map) if map.contains_key("region_id") => std::slice::from_ref(val),
        Value::Object(map) => map
            .get("regions")
            .and_then(Value::as_array)
            .expect("--resource must be an array of regions or a mapping with key 'regions'"),
        _ => {
            panic!("--resource must be an array of regions or a mapping with key 'regions'")
        }
    };
    let mut out: Vec<Region> = Vec::new();
    for item in arr {
        let ri: RegionInput = serde_json::from_value(item.clone()).expect("Invalid region object");
        if let Some(r) = ri.to_region() {
            out.push(r);
        }
    }
    out
}

pub fn seqspec_insert_reads(
    mut spec: Assay,
    modality: &str,
    reads: Vec<Read>,
    after: Option<&str>,
) -> Result<Assay, String> {
    spec.insert_reads(reads, modality, after)?;
    Ok(spec)
}

pub fn seqspec_insert_regions(
    mut spec: Assay,
    modality: &str,
    regions: Vec<Region>,
    after: Option<&str>,
) -> Result<Assay, String> {
    spec.insert_regions(regions, modality, after)?;
    Ok(spec)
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
    fn test_insert_reads_at_beginning() {
        let spec = dogma_spec();
        let orig_count = spec.get_seqspec("rna").len();
        let new_read = Read::new(
            "test_read".into(),
            "Test Read".into(),
            "rna".into(),
            "primer1".into(),
            50,
            50,
            "pos".into(),
            vec![],
        );
        let spec = seqspec_insert_reads(spec, "rna", vec![new_read], None).unwrap();
        let reads = spec.get_seqspec("rna");
        assert_eq!(reads.len(), orig_count + 1);
        assert_eq!(reads[0].read_id, "test_read"); // inserted at beginning
    }

    #[test]
    fn test_insert_reads_after_specific_read() {
        let spec = dogma_spec();
        let new_read = Read::new(
            "test_read".into(),
            "Test Read".into(),
            "rna".into(),
            "primer1".into(),
            50,
            50,
            "pos".into(),
            vec![],
        );
        let spec = seqspec_insert_reads(spec, "rna", vec![new_read], Some("rna_R1")).unwrap();
        let reads = spec.get_seqspec("rna");
        assert_eq!(reads.len(), 3);
        assert_eq!(reads[0].read_id, "rna_R1");
        assert_eq!(reads[1].read_id, "test_read"); // after rna_R1
        assert_eq!(reads[2].read_id, "rna_R2");
    }

    #[test]
    fn test_insert_reads_sets_modality() {
        let spec = dogma_spec();
        let new_read = Read::new(
            "test_read".into(),
            "Test Read".into(),
            "wrong".into(),
            "".into(),
            50,
            50,
            "pos".into(),
            vec![],
        );
        let spec = seqspec_insert_reads(spec, "rna", vec![new_read], None).unwrap();
        let reads = spec.get_seqspec("rna");
        assert_eq!(reads[0].modality, "rna"); // modality was corrected
    }

    #[test]
    fn test_insert_regions_at_beginning() {
        let spec = dogma_spec();
        let rna_lib = spec.get_libspec("rna").unwrap();
        let orig_child_count = rna_lib.regions.len();
        let new_region = Region::new(
            "test_region".into(),
            "custom".into(),
            "Test Region".into(),
            "fixed".into(),
            "ACGT".into(),
            4,
            4,
            None,
            vec![],
        );
        let spec = seqspec_insert_regions(spec, "rna", vec![new_region], None).unwrap();
        let rna_lib = spec.get_libspec("rna").unwrap();
        assert_eq!(rna_lib.regions.len(), orig_child_count + 1);
        assert_eq!(rna_lib.regions[0].region_id, "test_region"); // at beginning
    }

    #[test]
    fn test_insert_regions_after_specific_region() {
        let spec = dogma_spec();
        let rna_lib = spec.get_libspec("rna").unwrap();
        let first_child_id = rna_lib.regions[0].region_id.clone();
        let new_region = Region::new(
            "test_region".into(),
            "custom".into(),
            "Test Region".into(),
            "fixed".into(),
            "ACGT".into(),
            4,
            4,
            None,
            vec![],
        );
        let spec =
            seqspec_insert_regions(spec, "rna", vec![new_region], Some(&first_child_id)).unwrap();
        let rna_lib = spec.get_libspec("rna").unwrap();
        assert_eq!(rna_lib.regions[0].region_id, first_child_id);
        assert_eq!(rna_lib.regions[1].region_id, "test_region");
    }

    #[test]
    fn reject_invalid_offset_before_inserting_reads() {
        let val = serde_json::json!([{"read_id":"R1"}, {"read_id":"R2", "offset":-1}]);
        assert!(load_reads_from_value(&val, "rna")
            .unwrap_err()
            .contains("offset"));
    }

    #[test]
    fn test_parse_resource_reads_json() {
        let json = r#"[{"read_id":"r1","name":"Read 1","min_len":50,"max_len":50,"strand":"pos"}]"#;
        let val = parse_resource(json);
        let reads = load_reads_from_value(&val, "rna").unwrap();
        assert_eq!(reads.len(), 1);
        assert_eq!(reads[0].read_id, "r1");
        assert_eq!(reads[0].name, "Read 1");
        assert_eq!(reads[0].modality, "rna");
    }

    #[test]
    fn test_parse_resource_reads_mapping() {
        let json = r#"{"reads":[{"read_id":"r1","name":"Read 1","min_len":50,"max_len":50,"strand":"pos"}]}"#;
        let val = parse_resource(json);
        let reads = load_reads_from_value(&val, "rna").unwrap();
        assert_eq!(reads.len(), 1);
        assert_eq!(reads[0].read_id, "r1");
        assert_eq!(reads[0].modality, "rna");
    }

    #[test]
    fn test_parse_resource_regions_json() {
        let json = r#"[{"region_id":"r1","region_type":"barcode","name":"BC","sequence_type":"onlist","sequence":"NNNN","min_len":4,"max_len":4}]"#;
        let val = parse_resource(json);
        let regions = load_regions_from_value(&val);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].region_id, "r1");
        assert_eq!(regions[0].region_type, "barcode");
        assert_eq!(regions[0].sequence, "NNNN");
    }

    #[test]
    fn test_parse_resource_regions_accepts_region_type_list() {
        let json = r#"[{"region_id":"r1","region_type":["RGN:partition:sample","RGN:technical:index7"],"name":"I7","sequence_type":"onlist","sequence":"NNNN","min_len":4,"max_len":4}]"#;
        let val = parse_resource(json);
        let regions = load_regions_from_value(&val);
        assert_eq!(regions.len(), 1);
        assert!(regions[0].region_type.matches("index7"));
        assert!(regions[0].region_type.matches("RGN:partition:sample"));
    }

    #[test]
    fn test_parse_resource_regions_mapping() {
        let json = r#"{"regions":[{"region_id":"r1","region_type":"barcode","name":"BC","sequence_type":"onlist","sequence":"NNNN","min_len":4,"max_len":4}]}"#;
        let val = parse_resource(json);
        let regions = load_regions_from_value(&val);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].region_id, "r1");
    }

    #[test]
    fn test_parse_resource_accepts_yaml_file() {
        let tmp_path = std::env::temp_dir().join(format!(
            "seqspec_insert_{}_resource.yaml",
            std::process::id()
        ));
        fs::write(
            &tmp_path,
            "- region_id: inserted_region\n  region_type: linker\n  name: Inserted Region\n  sequence_type: fixed\n  sequence: ACGT\n  min_len: 4\n  max_len: 4\n",
        )
        .unwrap();

        let parsed = parse_resource(tmp_path.to_str().unwrap());
        assert!(parsed.is_array());
        assert_eq!(parsed[0]["region_id"], "inserted_region");

        let _ = fs::remove_file(tmp_path);
    }

    #[test]
    fn test_insert_regions_updates_len() {
        let spec = dogma_spec();
        let rna_lib = spec.get_libspec("rna").unwrap();
        let (orig_min, orig_max) = rna_lib.get_len();
        let new_region = Region::new(
            "extra".into(),
            "custom".into(),
            "Extra".into(),
            "fixed".into(),
            "ACGTACGT".into(),
            8,
            8,
            None,
            vec![],
        );
        let spec = seqspec_insert_regions(spec, "rna", vec![new_region], None).unwrap();
        let rna_lib = spec.get_libspec("rna").unwrap();
        // update_attr is called inside insert_regions, so lengths should be updated
        assert_eq!(rna_lib.min_len, orig_min + 8);
        assert_eq!(rna_lib.max_len, orig_max + 8);
    }

    #[test]
    fn test_insert_reads_invalid_modality_returns_error() {
        let spec = dogma_spec();
        let new_read = Read::new(
            "bad_read".into(),
            "Bad Read".into(),
            "".into(),
            "primer1".into(),
            10,
            10,
            "pos".into(),
            vec![],
        );
        let result = seqspec_insert_reads(spec, "missing", vec![new_read], None);
        assert!(result.is_err());
    }

    #[test]
    fn test_insert_regions_missing_after_returns_error() {
        let spec = dogma_spec();
        let new_region = Region::new(
            "bad_region".into(),
            "custom".into(),
            "Bad Region".into(),
            "fixed".into(),
            "ACGT".into(),
            4,
            4,
            None,
            vec![],
        );
        let result = seqspec_insert_regions(spec, "rna", vec![new_region], Some("missing"));
        assert!(result.is_err());
    }
}

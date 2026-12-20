use crate::auth::RemoteAccess;
use crate::models::assay::Assay;
use crate::models::file::File;
use crate::models::region::Region;
use crate::models::region_type::RegionTypeValue;
use crate::utils;
use clap::Args;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

pub(crate) const CURRENT_SEQSPEC_VERSION: &str = "0.5.0";

pub(crate) enum UpgradeStep {
    AddFiles,
    BumpVersion,
    Current,
}

pub(crate) fn upgrade_step(version: &str) -> Result<UpgradeStep, String> {
    match version {
        "0.0.0" | "0.1.0" | "0.1.1" | "0.2.0" => Ok(UpgradeStep::AddFiles),
        "0.3.0" => Ok(UpgradeStep::BumpVersion),
        "0.4.0" | CURRENT_SEQSPEC_VERSION | crate::read::OFFSET_VERSION => Ok(UpgradeStep::Current),
        _ => Err(format!("Unsupported version: {version}. Must be one of ['0.0.0', '0.1.0', '0.1.1', '0.2.0', '0.3.0', '0.4.0', '0.5.0', '0.6.0']")),
    }
}

#[derive(Debug, Args)]
pub struct UpgradeArgs {
    #[clap(help = "Path or URL to sequencing specification YAML", required = true)]
    yaml: String,

    #[clap(short, long, help = "Path to output file", value_name = "OUT")]
    output: Option<PathBuf>,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    auth_profile: Option<String>,
}

pub fn run_upgrade(args: &UpgradeArgs) {
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    validate_upgrade_args(args, &remote_access);
    let spec = utils::load_spec_source(&args.yaml, &remote_access).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    let version = spec
        .seqspec_version
        .clone()
        .unwrap_or_else(|| "0.0.0".to_string());
    let upgraded = try_seqspec_upgrade(spec, &version).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });

    let bytes = upgraded.to_bytes().unwrap();
    if let Some(out) = &args.output {
        let mut f = fs::File::create(out).unwrap();
        f.write_all(&bytes).unwrap();
    } else {
        println!("{}", String::from_utf8_lossy(&bytes));
    }
}

fn validate_upgrade_args(args: &UpgradeArgs, remote_access: &RemoteAccess) {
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

pub fn seqspec_upgrade(spec: Assay, version: &str) -> Assay {
    try_seqspec_upgrade(spec, version).unwrap_or_else(|err| panic!("{err}"))
}

pub fn try_seqspec_upgrade(spec: Assay, version: &str) -> Result<Assay, String> {
    if version == crate::read::OFFSET_VERSION {
        spec.validate_read_version()?;
        return Ok(spec);
    }
    if spec.seqspec_version.as_deref() == Some(crate::read::OFFSET_VERSION)
        || spec.sequence_spec.iter().any(|read| read.offset != 0)
    {
        return Err("cannot downgrade a read with a nonzero offset".into());
    }
    let upgraded = match upgrade_step(version)? {
        UpgradeStep::AddFiles => upgrade_0_2_0_to_0_4_0(spec),
        UpgradeStep::BumpVersion => upgrade_0_3_0_to_0_4_0(spec),
        UpgradeStep::Current => spec,
    };
    Ok(upgrade_region_types_to_0_5_0(upgraded))
}

fn upgrade_region_types_to_0_5_0(spec: Assay) -> Assay {
    fn visit(region: &mut Region) {
        let terms = region.region_type.upgraded_terms();
        region.region_type = RegionTypeValue::from(terms);
        for child in &mut region.regions {
            visit(child);
        }
    }

    let mut spec = spec;
    for region in &mut spec.library_spec {
        visit(region);
    }
    spec.seqspec_version = Some(CURRENT_SEQSPEC_VERSION.to_string());
    spec
}

fn upgrade_0_3_0_to_0_4_0(spec: Assay) -> Assay {
    // 0.3.0 and 0.4.0 are identical
    let mut spec = spec;
    spec.seqspec_version = Some("0.4.0".to_string());
    spec
}

fn upgrade_0_2_0_to_0_4_0(spec: Assay) -> Assay {
    let mut spec = spec;
    // ensure reads have files
    for r in &mut spec.sequence_spec {
        if r.files.is_empty() {
            r.update_files(vec![File::new(
                r.read_id.clone(),
                r.read_id.clone(),
                "".to_string(),
                0,
                "".to_string(),
                "".to_string(),
                "".to_string(),
            )]);
        }
    }

    fn fill_missing_onlist_id(region: &mut Region) {
        if let Some(onlist) = &mut region.onlist {
            if onlist.file_id.is_empty() {
                onlist.file_id.clone_from(&onlist.filename);
            }
        }
        for child in &mut region.regions {
            fill_missing_onlist_id(child);
        }
    }
    for region in &mut spec.library_spec {
        fill_missing_onlist_id(region);
    }
    spec.seqspec_version = Some("0.4.0".to_string());
    spec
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
    fn unsupported_version_is_reported_before_editing() {
        let err = try_seqspec_upgrade(dogma_spec(), "future").unwrap_err();
        assert!(err.starts_with("Unsupported version: future."));
    }

    #[test]
    fn test_upgrade_0_4_0_is_idempotent() {
        let spec = dogma_spec();
        let upgraded = seqspec_upgrade(spec.clone(), "0.4.0");
        assert_eq!(upgraded.seqspec_version, Some("0.5.0".to_string()));
        assert_eq!(upgraded.modalities, spec.modalities);
        assert_eq!(upgraded.sequence_spec.len(), spec.sequence_spec.len());
    }

    #[test]
    fn test_upgrade_0_3_0_sets_version() {
        let mut spec = dogma_spec();
        spec.seqspec_version = Some("0.3.0".to_string());
        let upgraded = seqspec_upgrade(spec, "0.3.0");
        assert_eq!(upgraded.seqspec_version, Some("0.5.0".to_string()));
    }

    #[test]
    fn test_upgrade_0_2_0_adds_files_to_reads() {
        let mut spec = dogma_spec();
        // Remove files from a read to simulate 0.2.0
        spec.sequence_spec[0].files.clear();
        assert!(spec.sequence_spec[0].files.is_empty());
        let upgraded = upgrade_0_2_0_to_0_4_0(spec);
        // After upgrade, the read should have a placeholder file
        assert!(!upgraded.sequence_spec[0].files.is_empty());
        assert_eq!(
            upgraded.sequence_spec[0].files[0].file_id,
            upgraded.sequence_spec[0].read_id
        );
    }

    #[test]
    fn test_upgrade_0_2_0_preserves_existing_files() {
        let spec = dogma_spec();
        let orig_files_len = spec.sequence_spec[0].files.len();
        assert!(orig_files_len > 0);
        let upgraded = upgrade_0_2_0_to_0_4_0(spec);
        // Reads that already had files should keep them unchanged
        assert_eq!(upgraded.sequence_spec[0].files.len(), orig_files_len);
    }

    #[test]
    fn test_upgrade_sets_version_0_5_0() {
        let mut spec = dogma_spec();
        spec.seqspec_version = Some("0.2.0".to_string());
        let upgraded = seqspec_upgrade(spec, "0.2.0");
        assert_eq!(upgraded.seqspec_version, Some("0.5.0".to_string()));
    }

    #[test]
    fn test_upgrade_loaded_legacy_0_2_spec() {
        let spec = load_spec(&PathBuf::from(
            "tests/fixtures/legacy_0_2_missing_fields.yaml",
        ));
        assert!(spec.sequence_spec[0].files.is_empty());

        let upgraded = seqspec_upgrade(spec, "0.2.0");
        assert_eq!(upgraded.seqspec_version, Some("0.5.0".to_string()));
        assert_eq!(upgraded.sequence_spec[0].files.len(), 1);
        assert_eq!(
            upgraded.sequence_spec[0].files[0].file_id,
            upgraded.sequence_spec[0].read_id
        );

        let barcode = upgraded.library_spec[0]
            .get_region_by_id("barcode")
            .into_iter()
            .next()
            .expect("barcode region");
        let onlist = barcode.onlist.expect("barcode onlist");
        assert_eq!(onlist.file_id, "whitelist.txt.gz");
        assert_eq!(onlist.filename, "whitelist.txt.gz");
        assert_eq!(onlist.md5, "abc123");
    }

    #[test]
    fn test_upgrade_loaded_legacy_0_3_tagged_protocol_spec() {
        let spec = load_spec(&PathBuf::from(
            "tests/fixtures/legacy_0_3_tagged_protocol_objects.yaml",
        ));

        let upgraded = seqspec_upgrade(spec, "0.3.0");
        assert_eq!(upgraded.seqspec_version, Some("0.5.0".to_string()));

        let sequence_kit = upgraded.sequence_kit.expect("sequence kit");
        assert_eq!(sequence_kit.len(), 1);
        assert_eq!(sequence_kit[0].kit_id, "NovaSeq X Series 10B Reagent Kit");

        let library_protocol = upgraded.library_protocol.expect("library protocol");
        assert_eq!(library_protocol.len(), 1);
        assert_eq!(
            library_protocol[0].protocol_id,
            "single-cell RNA sequencing assay (OBI:0002631)"
        );
    }

    #[test]
    fn test_upgrade_converts_region_types_to_ontology_terms() {
        let spec = dogma_spec();
        let upgraded = seqspec_upgrade(spec, "0.4.0");
        let barcode = upgraded.library_spec[0]
            .get_region_by_region_type("barcode")
            .into_iter()
            .next()
            .expect("barcode region");
        assert!(barcode.region_type.has_term("RGN:partition:cell"));
        assert_eq!(barcode.region_type.values(), vec!["RGN:partition:cell"]);
    }

    #[test]
    fn test_upgrade_preserves_index_outputs_for_real_spec() {
        use crate::seqspec_index::{format_index, seqspec_index};

        let spec = dogma_spec();
        let upgraded = seqspec_upgrade(spec.clone(), "0.4.0");
        for tool in ["kb", "simpleaf", "starsolo", "fgbio", "tab"] {
            let modality = "rna".to_string();
            let ids: Vec<String> = Vec::new();
            let idtype = "read".to_string();
            let rev = false;
            let tool = tool.to_string();
            let old = format_index(
                &seqspec_index(&spec, &modality, &ids, &idtype, &rev),
                &tool,
                &None,
            );
            let new = format_index(
                &seqspec_index(&upgraded, &modality, &ids, &idtype, &rev),
                &tool,
                &None,
            );
            assert_eq!(new, old, "tool {tool}");
        }
    }
}

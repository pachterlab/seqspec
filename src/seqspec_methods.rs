use crate::auth::RemoteAccess;
use crate::models::assay::Assay;
use crate::models::read::Read;
use crate::models::region::Region;
use crate::utils;
use clap::Args;
use std::fmt::Display;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Args)]
pub struct MethodsArgs {
    #[clap(help = "Path or URL to sequencing specification YAML", required = true)]
    yaml: String,

    #[clap(
        short,
        long,
        help = "Modality",
        value_name = "MODALITY",
        required = true
    )]
    modality: String,

    #[clap(short, long, help = "Path to output file", value_name = "OUT")]
    output: Option<PathBuf>,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    auth_profile: Option<String>,
}

pub fn run_methods(args: &MethodsArgs) {
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    validate_methods_args(args, &remote_access);
    let spec = utils::load_spec_source(&args.yaml, &remote_access).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });

    let text = try_seqspec_methods(&spec, &args.modality).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });
    if let Some(out) = &args.output {
        if let Err(err) = fs::write(out, text) {
            eprintln!("{}: {err}", out.display());
            std::process::exit(1);
        }
    } else {
        println!("{}", text);
    }
}

fn validate_methods_args(args: &MethodsArgs, remote_access: &RemoteAccess) {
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

pub fn seqspec_methods(spec: &Assay, modality: &str) -> String {
    try_seqspec_methods(spec, modality).expect("modality not found")
}

pub fn try_seqspec_methods(spec: &Assay, modality: &str) -> Result<String, String> {
    let mut m = format!(
        "Methods\nThe {} portion of the {} assay was generated on {}.\n    ",
        modality, spec.name, spec.date
    );
    m.push_str(&format_library_spec(spec, modality)?);
    Ok(m)
}

pub(crate) fn format_library_spec(spec: &Assay, modality: &str) -> Result<String, String> {
    let root = &spec.library_spec[spec.library_index(modality)?];
    // Python uses the last matching entry when a modality is listed twice.
    let lib_prot = spec
        .library_protocol
        .iter()
        .flatten()
        .rfind(|p| p.modality == modality)
        .map_or("None", |p| p.protocol_id.as_str());
    let lib_kit = spec
        .library_kit
        .iter()
        .flatten()
        .rfind(|k| k.modality == modality)
        .map_or("None", |k| k.kit_id.as_str());
    let seq_prot = spec
        .sequence_protocol
        .iter()
        .flatten()
        .rfind(|p| p.modality == modality)
        .map_or("None", |p| p.protocol_id.as_str());
    let seq_kit = spec
        .sequence_kit
        .iter()
        .flatten()
        .rfind(|k| k.modality == modality)
        .map_or("None", |k| k.kit_id.as_str());

    // Keep the historical heading and whitespace of Python's methods output.
    let mut s = format!(
        "\nLibary structure\n\nThe library was generated using the {lib_prot} library protocol and {lib_kit} library kit. The library contains the following elements:\n\n"
    );
    for (idx, r) in root.get_leaves().iter().enumerate() {
        s.push_str(&format_region(r, idx + 1));
    }
    s.push_str(&format!(
        "\n\nSequence structure\n\nThe library was sequenced on a {seq_prot} using the {seq_kit} sequencing kit. The library was sequenced using the following configuration:\n\n"
    ));
    for (idx, r) in spec.get_seqspec(modality).iter().enumerate() {
        s.push_str(&format_read(r, idx + 1));
    }
    Ok(s)
}

pub(crate) fn format_region(region: &Region, idx: impl Display) -> String {
    let mut s = format!(
        "{}. {}: {}-{}bp {} sequence ({})",
        idx, region.name, region.min_len, region.max_len, region.sequence_type, region.sequence
    );
    if let Some(ol) = &region.onlist {
        s.push_str(&format!(", onlist file: {}.\n", ol.filename));
    } else {
        s.push_str(".\n");
    }
    s
}

pub(crate) fn format_read(read: &Read, idx: impl Display) -> String {
    let strand = if read.strand == "pos" {
        "positive"
    } else {
        "negative"
    };
    let description = if read.offset == 0 {
        format!(
            "{} cycles on the {} strand using the {} primer",
            read.max_len, strand, read.primer_id
        )
    } else {
        let unit = if read.offset == 1 { "base" } else { "bases" };
        format!(
            "{} retained bases on the {} strand after skipping {} {} past the {} primer",
            read.max_len, strand, read.offset, unit, read.primer_id
        )
    };
    let mut s = format!(
        "- {}: {}. The following files contain the sequences in Read {}:\n",
        read.name, description, idx
    );
    for (i, f) in read.files.iter().enumerate() {
        s.push_str("  ");
        s.push_str(&format_read_file(&f.filename, i + 1));
    }
    s
}

pub(crate) fn format_read_file(filename: &str, idx: impl Display) -> String {
    format!("- File {idx}: {filename}\n")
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
    fn test_methods_output_rna() {
        let spec = dogma_spec();
        let text = seqspec_methods(&spec, "rna");
        assert!(text.starts_with("Methods\nThe rna portion of the DOGMAseq-DIG/Illumina assay"));
        assert!(text.contains("Libary structure"));
        assert!(text.contains("Sequence structure"));
        // Should mention the 5 RNA leaf regions
        assert!(text.contains("Cell Barcode"));
        assert!(text.contains("umi"));
        assert!(text.contains("cdna"));
    }

    #[test]
    fn methods_uses_last_matching_metadata() {
        let mut spec = dogma_spec();
        let protocols = spec.library_protocol.as_mut().unwrap();
        let mut replacement = protocols
            .iter()
            .find(|p| p.modality == "rna")
            .unwrap()
            .clone();
        replacement.protocol_id = "last RNA entry".into();
        protocols.push(replacement.clone());
        replacement.modality = "protein".into();
        replacement.protocol_id = "different modality".into();
        protocols.push(replacement);
        spec.library_kit = None;
        let text = try_seqspec_methods(&spec, "rna").unwrap();
        assert!(text.contains("the last RNA entry library protocol and None library kit"));
        assert!(!text.contains("different modality"));
    }

    #[test]
    fn test_format_region() {
        let region = Region::new(
            "bc".into(),
            "barcode".into(),
            "Cell Barcode".into(),
            "onlist".into(),
            "NNNNNNNNNNNNNNNN".into(),
            16,
            16,
            None,
            vec![],
        );
        let s = format_region(&region, 1);
        assert_eq!(
            s,
            "1. Cell Barcode: 16-16bp onlist sequence (NNNNNNNNNNNNNNNN).\n"
        );
    }

    #[test]
    fn test_format_region_with_onlist() {
        let onlist = crate::models::onlist::Onlist::new(
            "ol".into(),
            "barcodes.txt".into(),
            "txt".into(),
            0,
            "".into(),
            "local".into(),
            "".into(),
        );
        let region = Region::new(
            "bc".into(),
            "barcode".into(),
            "Cell Barcode".into(),
            "onlist".into(),
            "N".repeat(16),
            16,
            16,
            Some(onlist),
            vec![],
        );
        let s = format_region(&region, 1);
        assert_eq!(s, "1. Cell Barcode: 16-16bp onlist sequence (NNNNNNNNNNNNNNNN), onlist file: barcodes.txt.\n");
    }

    #[test]
    fn test_format_read() {
        let read = Read::new(
            "R1".into(),
            "Read 1".into(),
            "rna".into(),
            "truseq_read1".into(),
            28,
            28,
            "pos".into(),
            vec![],
        );
        let s = format_read(&read, 1);
        assert_eq!(s, "- Read 1: 28 cycles on the positive strand using the truseq_read1 primer. The following files contain the sequences in Read 1:\n");
    }

    #[test]
    fn test_format_read_file() {
        let s = format_read_file("reads_R1.fastq.gz", 1);
        assert_eq!(s, "- File 1: reads_R1.fastq.gz\n");
    }

    #[test]
    fn test_methods_other_modalities() {
        let spec = dogma_spec();
        for modality in ["atac", "protein", "tag"] {
            let text = seqspec_methods(&spec, modality);
            assert!(text.contains("Methods"));
            assert!(text.contains(modality));
        }
    }

    #[test]
    fn test_format_library_spec_sections() {
        let spec = dogma_spec();
        let text = format_library_spec(&spec, "rna").unwrap();
        assert!(text.contains("Libary structure"));
        assert!(text.contains("Sequence structure"));
        assert!(text.contains("library protocol"));
        assert!(text.contains("sequencing kit"));
    }
}

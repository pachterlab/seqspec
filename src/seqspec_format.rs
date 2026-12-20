use crate::utils;
use std::fs;
use std::path::PathBuf;

use crate::assay::Assay;
use clap::Args;

#[derive(Debug, Args)]
pub struct FormatArgs {
    #[clap(short, long, help = "Output file path", value_name = "OUT")]
    output: Option<PathBuf>,

    #[clap(help = "Sequencing specification yaml file", required = true)]
    yaml: PathBuf,
}

pub fn validate_format_args(args: &FormatArgs) {
    if !args.yaml.exists() {
        eprintln!("Input file does not exist: {}", args.yaml.display());
        std::process::exit(1);
    }
    if let Some(out) = &args.output {
        if out.exists() && !out.is_file() {
            eprintln!("Output path exists but is not a file: {}", out.display());
            std::process::exit(1);
        }
    }
}

pub fn run_format(args: &FormatArgs) {
    validate_format_args(args);
    let mut spec = utils::load_spec_path(&args.yaml).unwrap_or_else(|err| {
        eprintln!("{err:#}");
        std::process::exit(1);
    });
    seqspec_format(&mut spec).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });
    let yaml = formatted_yaml(&spec).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });
    if let Some(output) = &args.output {
        if let Err(err) = fs::write(output, yaml) {
            eprintln!("{}: {err}", output.display());
            std::process::exit(1);
        }
    } else {
        println!("{yaml}");
    }
}

fn seqspec_format(spec: &mut Assay) -> Result<(), &'static str> {
    apply_input_defaults(spec);
    spec.try_update_spec()
}

pub(crate) fn apply_input_defaults(spec: &mut Assay) {
    // AssayInput.to_assay() uses empty lists for omitted legacy fields.
    spec.sequence_protocol.get_or_insert_default();
    spec.sequence_kit.get_or_insert_default();
    spec.library_protocol.get_or_insert_default();
    spec.library_kit.get_or_insert_default();
}

pub(crate) fn formatted_yaml(spec: &Assay) -> Result<String, serde_yaml::Error> {
    let mut yaml = serde_yaml::to_string(spec)?;
    // serde_yaml writes ISO dates as plain strings. YAML 1.1 readers such as
    // PyYAML otherwise turn them into date objects when reloading the output.
    let date = &spec.date;
    if date.len() == 10
        && date.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
    {
        yaml = yaml.replacen(
            &format!("\ndate: {date}\n"),
            &format!("\ndate: '{date}'\n"),
            1,
        );
    }
    Ok(yaml)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::assay::Assay;
    use crate::models::region::Region;
    use crate::utils::load_spec;

    fn dogma_spec() -> Assay {
        load_spec(&PathBuf::from("tests/fixtures/spec.yaml"))
    }

    fn leaf(id: &str, seq: &str, stype: &str, len: i64) -> Region {
        Region::new(
            id.into(),
            "barcode".into(),
            id.into(),
            stype.into(),
            seq.into(),
            len,
            len,
            None,
            vec![],
        )
    }

    fn make_joined(children: Vec<Region>) -> Assay {
        let parent = Region::new(
            "rna".into(),
            "rna".into(),
            "rna".into(),
            "joined".into(),
            "".into(),
            0,
            0,
            None,
            children,
        );
        Assay::new(
            "test".into(),
            "test".into(),
            "".into(),
            "".into(),
            "".into(),
            vec!["rna".into()],
            "".into(),
            vec![],
            vec![parent],
            None,
            None,
            None,
            None,
            None,
        )
    }

    #[test]
    fn test_format_updates_joined_parent() {
        let mut spec = make_joined(vec![
            leaf("bc", "ATCG", "fixed", 4),
            leaf("umi", "AACCGG", "fixed", 6),
        ]);
        seqspec_format(&mut spec).unwrap();
        let lib = spec.get_libspec("rna").unwrap();
        assert_eq!(lib.min_len, 10);
        assert_eq!(lib.max_len, 10);
        assert_eq!(lib.sequence, "ATCGAACCGG");
    }

    #[test]
    fn format_uses_leaf_sequences_even_under_a_placeholder() {
        let mut mask = leaf("mask", "stale", "random", 0);
        mask.regions = vec![leaf("a", "GA", "fixed", 2), leaf("empty", "", "fixed", 3)];
        let mut spec = make_joined(vec![mask, leaf("b", "stale", "onlist", 2)]);
        seqspec_format(&mut spec).unwrap();
        let root = &spec.library_spec[0];
        assert_eq!(root.regions[0].sequence, "XXXXX");
        assert_eq!(root.regions[0].regions[1].sequence, "");
        assert_eq!(root.sequence, "GANN");
        assert_eq!((root.min_len, root.max_len), (7, 7));
        let first = spec.clone();
        seqspec_format(&mut spec).unwrap();
        assert_eq!(spec, first);
    }

    #[test]
    fn format_reports_overflow_instead_of_wrapping_parent_lengths() {
        let mut spec = make_joined(vec![
            leaf("a", "", "fixed", i64::MAX),
            leaf("b", "", "fixed", 1),
        ]);
        assert_eq!(seqspec_format(&mut spec), Err("minimum length overflow"));
    }

    #[test]
    fn test_format_random_sequences() {
        let mut spec = make_joined(vec![leaf("bc", "", "random", 16)]);
        seqspec_format(&mut spec).unwrap();
        let lib = spec.get_libspec("rna").unwrap();
        let bc = &lib.regions[0];
        assert_eq!(bc.sequence, "X".repeat(16));
    }

    #[test]
    fn test_format_onlist_sequences() {
        let mut spec = make_joined(vec![leaf("bc", "", "onlist", 16)]);
        seqspec_format(&mut spec).unwrap();
        let lib = spec.get_libspec("rna").unwrap();
        let bc = &lib.regions[0];
        assert_eq!(bc.sequence, "N".repeat(16));
    }

    #[test]
    fn test_format_preserves_fixed() {
        let mut spec = make_joined(vec![leaf("linker", "ATCGATCG", "fixed", 8)]);
        seqspec_format(&mut spec).unwrap();
        let lib = spec.get_libspec("rna").unwrap();
        assert_eq!(lib.regions[0].sequence, "ATCGATCG");
    }

    #[test]
    fn test_format_nested_regions() {
        let inner = Region::new(
            "inner".into(),
            "inner".into(),
            "inner".into(),
            "joined".into(),
            "".into(),
            0,
            0,
            None,
            vec![
                leaf("bc", "ATCG", "fixed", 4),
                leaf("umi", "AACC", "fixed", 4),
            ],
        );
        let mut spec = make_joined(vec![inner, leaf("linker", "GG", "fixed", 2)]);
        seqspec_format(&mut spec).unwrap();
        let lib = spec.get_libspec("rna").unwrap();
        assert_eq!(lib.min_len, 10);
        assert_eq!(lib.sequence, "ATCGAACCGG");
    }

    #[test]
    fn test_format_dogma_spec() {
        let mut spec = dogma_spec();
        seqspec_format(&mut spec).unwrap();
        // All modalities should have well-formed library_spec after format
        for m in spec.list_modalities() {
            let lib = spec.get_libspec(&m).unwrap();
            assert!(lib.min_len > 0, "modality {} should have min_len > 0", m);
        }
    }
}

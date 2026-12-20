use crate::models::assay::{library_position, Assay};
use crate::seqspec_format::{apply_input_defaults, formatted_yaml};
use crate::utils;
use anyhow::Context;
use clap::Args;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Args)]
pub struct SplitArgs {
    #[clap(help = "Sequencing specification yaml file", required = true)]
    yaml: PathBuf,

    #[clap(
        short,
        long,
        help = "Path to output files",
        value_name = "OUT",
        required = true
    )]
    output: PathBuf,
}

fn validate_split_args(args: &SplitArgs) {
    if !args.yaml.exists() {
        eprintln!("Input file does not exist: {}", args.yaml.display());
        std::process::exit(1);
    }
    if args.output.exists() && args.output.is_file() {
        eprintln!("Output path exists: {}", args.output.display());
        std::process::exit(1);
    }
}

pub fn run_split(args: &SplitArgs) {
    validate_split_args(args);
    if let Err(err) = write_splits(args) {
        eprintln!("{err:#}");
        std::process::exit(1);
    }
}

fn write_splits(args: &SplitArgs) -> anyhow::Result<()> {
    let mut spec = utils::load_spec_path(&args.yaml)?;
    apply_input_defaults(&mut spec);
    let specs = try_seqspec_split(&spec).map_err(anyhow::Error::msg)?;

    // Determine prefix (name + "." or "spec.")
    let prefix = args
        .output
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(|s| format!("{}.", s))
        .unwrap_or_else(|| "spec.".to_string());

    fs::create_dir_all(&args.output)
        .with_context(|| format!("Cannot create {}", args.output.display()))?;
    for spec_m in specs {
        let modality = &spec_m.modalities[0];
        let out_path = args.output.join(format!("{}{}.yaml", prefix, modality));
        fs::write(&out_path, formatted_yaml(&spec_m)?)
            .with_context(|| format!("Cannot write {}", out_path.display()))?;
    }
    Ok(())
}

// Select by position, not by ID: read IDs can repeat, and the Python binding
// needs the original typed models to construct an independent assay.
pub(crate) struct SplitPart<'a> {
    pub modality: &'a str,
    pub library: usize,
    pub reads: Vec<usize>,
}

pub(crate) fn split_parts<'a>(
    modalities: &'a [String],
    root_ids: impl Iterator<Item = Option<&'a str>> + Clone + 'a,
    read_modalities: impl Iterator<Item = Option<&'a str>> + Clone + 'a,
) -> impl Iterator<Item = Result<SplitPart<'a>, String>> + 'a {
    modalities.iter().map(move |modality| {
        let library = library_position(modalities, modality, root_ids.clone())?;
        let reads = read_modalities
            .clone()
            .enumerate()
            .filter_map(|(i, label)| (label == Some(modality.as_str())).then_some(i))
            .collect();
        Ok(SplitPart {
            modality,
            library,
            reads,
        })
    })
}

pub fn seqspec_split(spec: &Assay) -> Vec<Assay> {
    try_seqspec_split(spec).expect("invalid split specification")
}

pub fn try_seqspec_split(spec: &Assay) -> Result<Vec<Assay>, String> {
    let mut specs = Vec::with_capacity(spec.modalities.len());
    for part in split_parts(
        &spec.modalities,
        spec.library_spec.iter().map(|r| Some(r.region_id.as_str())),
        spec.sequence_spec.iter().map(|r| Some(r.modality.as_str())),
    ) {
        let part = part?;
        let mut spec_m = Assay::new(
            spec.assay_id.clone(),
            spec.name.clone(),
            spec.doi.clone(),
            spec.date.clone(),
            spec.description.clone(),
            vec![part.modality.to_owned()],
            spec.lib_struct.clone(),
            part.reads
                .iter()
                .map(|&i| spec.sequence_spec[i].clone())
                .collect(),
            vec![spec.library_spec[part.library].clone()],
            spec.sequence_protocol.clone(),
            spec.sequence_kit.clone(),
            spec.library_protocol.clone(),
            spec.library_kit.clone(),
            spec.seqspec_version.clone(),
        );
        spec_m.try_update_spec()?;
        specs.push(spec_m);
    }
    Ok(specs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::load_spec;

    fn dogma_spec() -> Assay {
        load_spec(&PathBuf::from("tests/fixtures/spec.yaml"))
    }

    #[test]
    fn split_formats_only_the_independent_outputs() {
        let mut spec = dogma_spec();
        spec.library_spec[0].sequence = "stale".into();
        spec.modalities.push(spec.modalities[0].clone());
        let mut parts = try_seqspec_split(&spec).unwrap();
        let repeated = parts.pop().unwrap();
        let first = &mut parts[0];
        assert_ne!(first.library_spec[0].sequence, "stale");
        first.library_spec[0].region_id.clear();
        first.sequence_spec[0].read_id.clear();
        first.sequence_protocol.as_mut().unwrap()[0].name.clear();
        assert_eq!(spec.library_spec[0].sequence, "stale");
        for original in [&spec, &repeated] {
            assert_eq!(original.library_spec[0].region_id, "protein");
            assert_eq!(original.sequence_spec[0].read_id, "protein_R1");
            assert!(!original.sequence_protocol.as_ref().unwrap()[0]
                .name
                .is_empty());
        }
    }

    #[test]
    fn test_split_produces_one_per_modality() {
        let spec = dogma_spec();
        let mods = spec.list_modalities();
        let splits = seqspec_split(&spec);
        assert_eq!(splits.len(), mods.len());
    }

    #[test]
    fn test_split_preserves_metadata() {
        let spec = dogma_spec();
        let splits = seqspec_split(&spec);
        for s in &splits {
            assert_eq!(s.assay_id, spec.assay_id);
            assert_eq!(s.name, spec.name);
            assert_eq!(s.doi, spec.doi);
        }
    }

    #[test]
    fn test_split_single_modality_each() {
        let spec = dogma_spec();
        let splits = seqspec_split(&spec);
        for s in &splits {
            assert_eq!(s.modalities.len(), 1);
            assert_eq!(s.library_spec.len(), 1);
        }
    }

    #[test]
    fn test_split_rna_reads_only() {
        let spec = dogma_spec();
        let splits = seqspec_split(&spec);
        let rna_spec = splits.iter().find(|s| s.modalities[0] == "rna").unwrap();
        for r in &rna_spec.sequence_spec {
            assert_eq!(r.modality, "rna");
        }
    }

    #[test]
    fn test_split_atac_reads_only() {
        let spec = dogma_spec();
        let splits = seqspec_split(&spec);
        let atac_spec = splits.iter().find(|s| s.modalities[0] == "atac").unwrap();
        for r in &atac_spec.sequence_spec {
            assert_eq!(r.modality, "atac");
        }
    }

    #[test]
    fn test_split_preserves_total_reads() {
        let spec = dogma_spec();
        let total_reads = spec.sequence_spec.len();
        let splits = seqspec_split(&spec);
        let split_total: usize = splits.iter().map(|s| s.sequence_spec.len()).sum();
        assert_eq!(split_total, total_reads);
    }
}

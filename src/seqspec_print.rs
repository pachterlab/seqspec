use crate::auth::RemoteAccess;
use crate::models::assay::Assay;
use crate::models::read::Read;
use crate::models::region::{Region, RegionCoordinate};
use crate::seqspec_html;
use crate::seqspec_static_render;
use crate::utils;
use clap::Args;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Debug, Args)]
pub struct PrintArgs {
    #[clap(help = "Path or URL to sequencing specification YAML", required = true)]
    yaml: String,

    #[clap(short, long, help = "Path to output file", value_name = "OUT")]
    output: Option<PathBuf>,

    #[clap(
        short,
        long,
        help = "Format",
        value_name = "FORMAT",
        default_value = "library-ascii",
        value_parser = ["library-ascii", "seqspec-ascii", "seqspec-html", "seqspec-png", "seqspec-pdf"],
    )]
    format: String,

    #[clap(
        long,
        help = "Region labels for PNG/PDF output",
        value_name = "LABEL",
        default_value = "name",
        value_parser = ["name", "region_id", "length", "name+length", "none"],
    )]
    label: String,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    auth_profile: Option<String>,
}

pub fn run_print(args: &PrintArgs) {
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    validate_print_args(args, &remote_access);

    let spec = utils::load_spec_source(&args.yaml, &remote_access).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    if is_static_format(&args.format) {
        let result = seqspec_static_render::render_static(&spec, &args.format, &args.label)
            .unwrap_or_else(|err| {
                eprintln!("{}", err);
                std::process::exit(1);
            });
        if let Some(out) = &args.output {
            fs::write(out, result).unwrap();
        } else {
            io::stdout().write_all(&result).unwrap();
        }
    } else {
        let result = seqspec_print(&spec, &args.format).unwrap_or_else(|err| {
            eprintln!("{}", err);
            std::process::exit(1);
        });

        if let Some(out) = &args.output {
            let mut fh = fs::File::create(out).unwrap();
            writeln!(fh, "{result}").unwrap();
        } else {
            println!("{result}");
        }
    }
}

fn validate_print_args(args: &PrintArgs, remote_access: &RemoteAccess) {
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
    if args.label != "name" && !is_static_format(&args.format) {
        eprintln!("--label is only supported with seqspec-png and seqspec-pdf");
        std::process::exit(1);
    }
}

pub fn seqspec_print(spec: &Assay, fmt: &str) -> Result<String, String> {
    match fmt {
        "library-ascii" => Ok(print_library_ascii(spec)),
        "seqspec-ascii" => print_seqspec_ascii(spec),
        "seqspec-html" => seqspec_html::render_seqspec_html(spec),
        "seqspec-png" | "seqspec-pdf" => {
            Err(format!("{} is a binary format; use render_static", fmt))
        }
        _ => Err(format!("Unsupported format: {}", fmt)),
    }
}

fn is_static_format(fmt: &str) -> bool {
    fmt == "seqspec-png" || fmt == "seqspec-pdf"
}

fn print_seqspec_ascii(spec: &Assay) -> Result<String, String> {
    let mut parts = Vec::new();
    for modality in &spec.modalities {
        let (p, n) = libseq(spec, modality)?;
        parts.push(format_libseq(spec, modality, p, n)?);
    }
    Ok(parts.join("\n"))
}

fn format_libseq(
    spec: &Assay,
    modality: &str,
    positive: Vec<String>,
    negative: Vec<String>,
) -> Result<String, String> {
    let libspec = spec
        .get_libspec(modality)
        .ok_or_else(|| format!("modality '{}' not found", modality))?;

    Ok(format_strands(
        modality,
        &libspec.sequence,
        positive,
        negative,
    ))
}

pub(crate) fn format_strands(
    modality: &str,
    sequence: &str,
    positive: Vec<String>,
    negative: Vec<String>,
) -> String {
    [
        modality.to_string(),
        "---".to_string(),
        positive.join("\n"),
        sequence.to_owned(),
        utils::complement_seq(sequence),
        negative.join("\n"),
    ]
    .join("\n")
}

fn libseq(spec: &Assay, modality: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let libspec = spec
        .get_libspec(modality)
        .ok_or_else(|| format!("modality '{}' not found", modality))?;
    let seqspec = spec.get_seqspec(modality);
    strand_lines(&libspec, &seqspec, modality)
}

pub(crate) fn strand_lines(
    libspec: &Region,
    seqspec: &[Read],
    modality: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut positive = Vec::new();
    let mut negative = Vec::new();

    for (idx, read) in seqspec.iter().enumerate() {
        let leaves = libspec.get_leaves_with_region_id(&read.primer_id);
        let primer_idx = leaves
            .iter()
            .position(|leaf| leaf.region_id == read.primer_id)
            .ok_or_else(|| {
                format!(
                    "primer_id '{}' not found in modality '{}'",
                    read.primer_id, modality
                )
            })?;

        let cuts: Vec<RegionCoordinate> = utils::project_regions_to_coordinates(leaves);
        let primer_pos = &cuts[primer_idx];
        let (start, _) = read.window(primer_pos.start, primer_pos.stop)?;
        let arrow = padding('-', read.max_len.saturating_sub(1))?;

        if read.strand == "pos" {
            let ws = padding(' ', start.saturating_sub(1))?;
            positive.push(format!("{}|{}>({}) {}", ws, arrow, idx + 1, read.read_id));
        } else if read.strand == "neg" {
            let ws = padding(' ', start)?;
            negative.push(format!("{}<{}|({}) {}", ws, arrow, idx + 1, read.read_id));
        }
    }

    Ok((positive, negative))
}

fn padding(c: char, length: i64) -> Result<String, String> {
    // A read can extend before position zero. Python repeats strings zero
    // times for negative lengths; casting that length to usize would wrap.
    let len = usize::try_from(length.max(0)).map_err(|_| "invalid print width")?;
    let mut result = String::new();
    result
        .try_reserve_exact(len)
        .map_err(|_| "invalid print width")?;
    result.extend(std::iter::repeat_n(c, len));
    Ok(result)
}

fn print_library_ascii(spec: &Assay) -> String {
    spec.library_spec
        .iter()
        .map(|region| render_region_tree(region, "", true))
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_region_tree(region: &Region, prefix: &str, is_last: bool) -> String {
    let branch = if prefix.is_empty() {
        ""
    } else if is_last {
        "└── "
    } else {
        "├── "
    };
    let mut lines = vec![format!(
        "{}{}{}({},{})",
        prefix, branch, region.region_id, region.min_len, region.max_len
    )];

    let child_prefix = if prefix.is_empty() {
        String::new()
    } else if is_last {
        format!("{}    ", prefix)
    } else {
        format!("{}│   ", prefix)
    };

    for (idx, child) in region.regions.iter().enumerate() {
        lines.push(render_region_tree(
            child,
            &child_prefix,
            idx + 1 == region.regions.len(),
        ));
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::load_spec;

    fn dogma_spec() -> Assay {
        load_spec(&PathBuf::from("tests/fixtures/spec.yaml"))
    }

    #[test]
    fn ascii_padding_never_wraps_negative_offsets() {
        assert_eq!(padding(' ', -7).unwrap(), "");
        assert_eq!(padding('-', 0).unwrap(), "");
        assert_eq!(padding('-', 3).unwrap(), "---");
    }

    #[test]
    fn test_print_library_ascii_contains_modalities_and_regions() {
        let rendered = print_library_ascii(&dogma_spec());
        assert!(rendered.contains("rna("));
        assert!(rendered.contains("rna_cell_bc"));
        assert!(rendered.contains("atac"));
    }

    #[test]
    fn test_print_seqspec_ascii_contains_reads_and_sequence() {
        let rendered = print_seqspec_ascii(&dogma_spec()).unwrap();
        assert!(rendered.contains("rna"));
        assert!(rendered.contains("rna_R1"));
        assert!(rendered.contains("rna_R2"));
        assert!(rendered.contains("---"));
    }

    #[test]
    fn test_print_seqspec_html_contains_payload() {
        let html = seqspec_print(&dogma_spec(), "seqspec-html").unwrap();
        assert!(html.contains("seqspec-view-data"));
        assert!(html.contains("DOGMAseq-DIG"));
    }
}

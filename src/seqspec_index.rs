use crate::auth::RemoteAccess;
use crate::utils;
use indexmap::{IndexMap, IndexSet};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use crate::models::assay::Assay;
use crate::models::coordinate::Coordinate;
use crate::models::region::{Region, RegionCoordinate, RegionCoordinateDifference};
use crate::models::region_type::{is_ontology_term, RegionTypeValue};
use crate::seqspec_file::list_files_by_file_id;
use crate::seqspec_find::find_by_region_id;
use clap::Args;
use std::collections::HashMap;

#[derive(Debug, Args)]
pub struct IndexArgs {
    #[clap(short, long, help = "Output file path", value_name = "OUT")]
    output: Option<PathBuf>,

    #[clap(help = "Path or URL to sequencing specification YAML", required = true)]
    yaml: String,

    #[clap(
        short,
        long,
        help = "Tool",
        value_name = "TOOL",
        value_parser = ["chromap", "fgbio", "kb", "kb-single", "relative", "seqkit", "simpleaf", "starsolo", "splitcode", "tab", "zumis"],
        default_value = "tab",
    )]
    tool: String,

    #[clap(
        short,
        long,
        help = "Selector",
        value_name = "SELECTOR",
        value_parser = ["read", "region", "file"],
        default_value = "read",
    )]
    selector: String,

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
        help = "IDs (comma-separated)",
        value_name = "IDS",
        value_delimiter = ','
    )]
    ids: Option<Vec<String>>,

    #[clap(long, help = "Returns 3'->5' region order", default_value = "false")]
    rev: bool,

    #[clap(long, hide = true, value_name = "SUBREGIONTYPE")]
    subregion_type: Option<String>,

    #[clap(
        long,
        help = "Drop duplicate source slices; refuse partial or uncertain overlaps",
        default_value = "false"
    )]
    no_overlap: bool,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    auth_profile: Option<String>,
}

pub fn validate_index_args(args: &IndexArgs, remote_access: &RemoteAccess) {
    if let Err(err) = utils::validate_source_exists(&args.yaml, remote_access) {
        eprintln!("{}", err);
        std::process::exit(1);
    }
    if args.modality.is_empty() {
        eprintln!("Please use `seqspec index -h` for help.");
        std::process::exit(1);
    }
    if args.selector.is_empty() {
        eprintln!("Please use `seqspec index -h` for help.");
        std::process::exit(1);
    }
}

pub fn run_index(args: &IndexArgs) {
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    validate_index_args(args, &remote_access);
    let spec = utils::load_spec_source(&args.yaml, &remote_access).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });

    let ids = args.ids.as_deref().unwrap_or_default();
    let mut index = try_seqspec_index(&spec, &args.modality, ids, &args.selector, args.rev)
        .unwrap_or_else(|err| {
            eprintln!("Cannot build index: {err}");
            std::process::exit(1);
        });
    if args.no_overlap {
        index = filter_index_no_overlap(index).unwrap_or_else(|err| {
            eprintln!("Cannot exclude overlaps: {err}");
            std::process::exit(1);
        });
    }
    let fmt = try_format_index(&index, &args.tool, args.subregion_type.as_deref()).unwrap_or_else(
        |err| {
            eprintln!("Cannot format index: {err}");
            std::process::exit(1);
        },
    );
    if let Some(output) = &args.output {
        if let Err(err) = fs::File::create(output).and_then(|mut file| writeln!(file, "{fmt}")) {
            eprintln!("Cannot write index to '{}': {err}", output.display());
            std::process::exit(1);
        }
    } else {
        println!("{}", fmt);
    }
}

/// Build an index for a spec with valid references.
///
/// # Panics
/// Panics on a missing read, primer or region. Use [`try_seqspec_index`] for unvalidated input.
pub fn seqspec_index(
    spec: &Assay,
    modality: &str,
    ids: &[String],
    idtype: &str,
    rev: &bool,
) -> Vec<Coordinate> {
    try_seqspec_index(spec, modality, ids, idtype, *rev).expect("invalid index reference")
}

/// Build the complete index or return the first mapping error, never a partial index.
pub fn try_seqspec_index(
    spec: &Assay,
    modality: &str,
    ids: &[String],
    idtype: &str,
    rev: bool,
) -> Result<Vec<Coordinate>, String> {
    build_index(spec, modality, ids, idtype, rev).map_err(|err| err.message(modality))
}

pub(crate) fn build_index(
    spec: &Assay,
    modality: &str,
    ids: &[String],
    idtype: &str,
    rev: bool,
) -> Result<Vec<Coordinate>, IndexError> {
    let mut indices = select_index(spec, modality, idtype, (!ids.is_empty()).then_some(ids))?;
    if rev {
        for index in &mut indices {
            index.rcv.reverse();
        }
    }
    Ok(indices)
}

#[derive(Debug)]
pub(crate) enum IndexError {
    Projection(String),
    Modality,
    Region(String),
    Read(String, utils::ReadMappingError),
}

impl IndexError {
    pub(crate) fn message(self, modality: &str) -> String {
        match self {
            Self::Modality => format!("Modality '{modality}' not found"),
            Self::Region(id) => format!("Region '{id}' not found in modality '{modality}'"),
            Self::Read(id, err) => format!("Read '{id}': {}", err.message(modality, &id)),
            Self::Projection(message) => message,
        }
    }
}

// The by-ID helpers distinguish an empty selection from an unfiltered query.
pub(crate) fn select_index(
    spec: &Assay,
    modality: &str,
    selector: &str,
    ids: Option<&[String]>,
) -> Result<Vec<Coordinate>, IndexError> {
    spec.validate_read_version()
        .map_err(IndexError::Projection)?;
    match (selector, ids) {
        ("file", None) => get_index_by_files(spec, modality),
        ("read", None) => get_index_by_reads(spec, modality),
        ("region", None) => get_index_by_regions(spec, modality),
        ("file", Some(ids)) => get_index_by_file_ids(spec, modality, ids),
        ("region", Some(ids)) => get_index_by_region_ids(spec, modality, ids),
        ("read", Some(ids)) => get_index_by_read_ids(spec, modality, ids),
        _ => Ok(Vec::new()),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("{0}")]
    Missing(&'static str),
    #[error("{0}")]
    Unsupported(String),
    #[error("Subtraction is not defined.")]
    Overlap,
}

/// Format an index known to be compatible with the requested tool.
/// Use try_format_index for unvalidated inputs.
pub fn format_index(index: &[Coordinate], tool: &str, subregion_type: &Option<String>) -> String {
    match try_format_index(index, tool, subregion_type.as_deref()) {
        Ok(output) => output,
        Err(FormatError::Missing(_)) => String::new(),
        Err(err) => panic!("{err}"),
    }
}

pub fn try_format_index(
    index: &[Coordinate],
    tool: &str,
    subregion_type: Option<&str>,
) -> Result<String, FormatError> {
    Ok(match tool {
        "chromap" => format_chromap(index)?,
        "fgbio" => index
            .iter()
            .map(format_fgbio_read_structure)
            .collect::<Result<Vec<_>, _>>()
            .map_err(FormatError::Unsupported)?
            .join(" "),
        "kb" | "kb-single" => format_kallisto_bus(index, tool == "kb-single"),
        "relative" => format_relative(index)?,
        "seqkit" => format_seqkit_subseq(index, subregion_type)?,
        "simpleaf" => format_simpleaf(index)?,
        "starsolo" => format_starsolo(index)?,
        "splitcode" => format_splitcode(index)?,
        "tab" => format_tab(index),
        "zumis" => format_zumis(index),
        _ => String::new(),
    })
}

fn get_index_by_files(spec: &Assay, modality: &str) -> Result<Vec<Coordinate>, IndexError> {
    let file_ids: Vec<_> = spec
        .sequence_spec
        .iter()
        .filter(|r| r.modality == modality)
        .flat_map(|r| &r.files)
        .map(|f| f.file_id.clone())
        .collect();
    get_index_by_file_ids(spec, modality, &file_ids)
}

fn get_index_by_reads(spec: &Assay, modality: &str) -> Result<Vec<Coordinate>, IndexError> {
    spec.sequence_spec
        .iter()
        .filter(|r| r.modality == modality)
        .map(|r| get_coordinate_by_read_id(spec, modality, &r.read_id))
        .collect()
}

fn get_index_by_regions(spec: &Assay, modality: &str) -> Result<Vec<Coordinate>, IndexError> {
    let i = spec
        .library_index(modality)
        .map_err(|_| IndexError::Modality)?;
    get_index_by_region_ids(
        spec,
        modality,
        std::slice::from_ref(&spec.library_spec[i].region_id),
    )
}

fn get_index_by_file_ids(
    spec: &Assay,
    modality: &str,
    file_ids: &[String],
) -> Result<Vec<Coordinate>, IndexError> {
    // File positions follow read declaration order, not the order of the query.
    list_files_by_file_id(spec, modality, file_ids)
        .into_iter()
        .filter_map(|(id, files)| Some((id, files.into_iter().next()?)))
        .map(|(id, file)| {
            let mut coord = get_coordinate_by_read_id(spec, modality, &id)?;
            coord.query_id = file.file_id;
            coord.query_name = file.filename;
            coord.query_type = "File".to_string();
            Ok(coord)
        })
        .collect()
}

fn get_index_by_region_ids(
    spec: &Assay,
    modality: &str,
    region_ids: &[String],
) -> Result<Vec<Coordinate>, IndexError> {
    region_ids
        .iter()
        .map(|id| get_coordinate_by_region_id(spec, modality, id))
        .collect()
}

fn get_index_by_read_ids(
    spec: &Assay,
    modality: &str,
    read_ids: &[String],
) -> Result<Vec<Coordinate>, IndexError> {
    read_ids
        .iter()
        .map(|id| get_coordinate_by_read_id(spec, modality, id))
        .collect()
}

fn get_coordinate_by_region_id(
    spec: &Assay,
    modality: &str,
    region_id: &str,
) -> Result<Coordinate, IndexError> {
    let rgn = find_by_region_id(spec, modality, region_id)
        .into_iter()
        .next()
        .ok_or_else(|| IndexError::Region(region_id.to_owned()))?;
    let leaves: Vec<Region> = rgn.get_leaves();
    let cuts: Vec<RegionCoordinate> = utils::project_regions_to_coordinates(leaves);
    Ok(Coordinate {
        query_id: rgn.region_id,
        query_name: rgn.name,
        query_type: "Region".to_string(),
        rcv: cuts,
        strand: "pos".to_string(),
        offset: 0,
    })
}

fn get_coordinate_by_read_id(
    spec: &Assay,
    modality: &str,
    read_id: &str,
) -> Result<Coordinate, IndexError> {
    let (read, rgns) = utils::try_map_read_id_to_regions(spec, modality, read_id)
        .map_err(|err| IndexError::Read(read_id.to_owned(), err))?;
    let new_rcs = utils::index_read_regions(&read, rgns).map_err(IndexError::Projection)?;
    Ok(Coordinate {
        query_id: read.read_id,
        query_name: read.name,
        query_type: "Read".to_string(),
        rcv: new_rcs,
        strand: read.strand,
        offset: read.offset,
    })
}
// Return one flag per cut so Python can keep the original coordinate objects.
pub(crate) fn non_overlapping(indices: &[Coordinate]) -> Result<Vec<Vec<bool>>, String> {
    // Even without an offset, mates can cover opposite ends of one region.
    let mut seen = HashMap::<&str, Vec<Option<(i64, i64)>>>::new();
    let mut masks = Vec::new();
    for coord in indices {
        let mut mask = Vec::new();
        for cut in &coord.rcv {
            let id = &cut.region.region_id;
            let span = cut.source_interval(&coord.strand);
            let previous = seen.entry(id).or_default();
            let mut keep = true;
            for &other in previous.iter() {
                match (span, other) {
                    (Some(a), Some(b)) if a == b => keep = false,
                    (Some((a, b)), Some((c, d))) if b <= c || d <= a => (),
                    _ => {
                        return Err(format!(
                        "cannot drop a partial or uncertain overlap in '{id}' without losing bases"
                    ))
                    }
                }
            }
            if keep {
                previous.push(span);
            }
            mask.push(keep);
        }
        masks.push(mask);
    }
    Ok(masks)
}

fn filter_index_no_overlap(mut indices: Vec<Coordinate>) -> Result<Vec<Coordinate>, String> {
    let masks = non_overlapping(&indices)?;
    for (coord, mask) in indices.iter_mut().zip(masks) {
        let mut flags = mask.into_iter();
        coord.rcv.retain(|_| flags.next() == Some(true));
    }
    Ok(indices)
}

pub(crate) fn fgbio_operator(region_type: &RegionTypeValue) -> Result<char, String> {
    let rt = region_type.to_uppercase();
    if region_type.is_cell_or_nucleus_barcode() {
        Ok('C')
    } else if region_type.is_molecule_barcode() {
        Ok('M')
    } else if region_type.is_index5() || region_type.is_index7() {
        Ok('B')
    } else if region_type.is_feature()
        || matches!(
            rt.as_str(),
            "ATAC"
                | "CDNA"
                | "CRISPR"
                | "GDNA"
                | "HIC"
                | "METHYL"
                | "PROTEIN"
                | "RNA"
                | "SGRNA_TARGET"
                | "TAG"
        )
    {
        Ok('T')
    } else if matches!(
        rt.as_str(),
        "ILLUMINA_P5"
            | "ILLUMINA_P7"
            | "LINKER"
            | "ME1"
            | "ME2"
            | "NEXTERA_READ1"
            | "NEXTERA_READ2"
            | "POLY_A"
            | "POLY_C"
            | "POLY_G"
            | "POLY_T"
            | "S5"
            | "S7"
            | "TRUSEQ_READ1"
            | "TRUSEQ_READ2"
    ) || region_type.is_technical_skip()
    {
        Ok('S')
    } else {
        Err(format!(
            "fgbio does not support region_type '{}'",
            region_type.display()
        ))
    }
}

fn format_fgbio_read_structure(coord: &Coordinate) -> Result<String, String> {
    if coord.query_type != "Read" && coord.query_type != "File" {
        return Err("fgbio only supports read or file selectors".to_string());
    }
    if coord.rcv.is_empty() {
        return Err(format!(
            "fgbio requires at least one region for {}",
            coord.query_id
        ));
    }

    let mut cuts = coord.rcv.iter().collect::<Vec<_>>();
    cuts.sort_by_key(|cut| cut.start);

    let mut expected_start = 0_i64;
    let mut segments: Vec<(char, Option<i64>)> = Vec::new();

    for (idx, cut) in cuts.iter().enumerate() {
        if cut.start != expected_start {
            return Err(format!(
                "fgbio requires contiguous read-local coordinates for {}",
                coord.query_id
            ));
        }
        let length = cut.stop - cut.start;
        if length <= 0 {
            return Err(format!(
                "fgbio requires positive segment lengths for {}",
                coord.query_id
            ));
        }

        let operator = fgbio_operator(&cut.region.region_type)?;
        let is_variable_terminal =
            idx + 1 == cuts.len() && cut.region.min_len != cut.region.max_len;
        let seg_length = if is_variable_terminal {
            None
        } else {
            Some(length)
        };

        if let Some((last_operator, last_length)) = segments.last_mut() {
            if *last_operator == operator {
                *last_length = match (*last_length, seg_length) {
                    (None, _) | (_, None) => None,
                    (Some(left), Some(right)) => Some(left + right),
                };
            } else {
                segments.push((operator, seg_length));
            }
        } else {
            segments.push((operator, seg_length));
        }

        expected_start = cut.stop;
    }

    Ok(segments
        .into_iter()
        .map(|(operator, length)| match length {
            Some(length) => format!("{length}{operator}"),
            None => format!("+{operator}"),
        })
        .collect())
}

fn format_kallisto_bus(indices: &[Coordinate], force_single: bool) -> String {
    let mut bcs = Vec::new();
    let mut umi = Vec::new();
    let mut features = Vec::new();
    let mut longest = 0;
    for (idx, coord) in indices.iter().enumerate() {
        for cut in &coord.rcv {
            let rt = &cut.region.region_type;
            let position = || format!("{idx},{},{}", cut.start, cut.stop);
            if rt.is_cell_or_nucleus_barcode() {
                bcs.push(position());
            } else if rt.is_molecule_barcode() {
                umi.push(position());
            } else if rt.is_feature() {
                if force_single {
                    let length = cut.stop - cut.start;
                    if length <= longest {
                        continue;
                    }
                    longest = length;
                    features.clear();
                }
                features.push(position());
            }
        }
    }
    if umi.is_empty() {
        umi.push("-1,-1,-1".to_string());
    }
    if bcs.is_empty() {
        bcs.push("-1,-1,-1".to_string());
    }
    format!("{}:{}:{}", bcs.join(","), umi.join(","), features.join(","))
}

fn format_seqkit_subseq(
    indices: &[Coordinate],
    subregion_type: Option<&str>,
) -> Result<String, FormatError> {
    let coord = indices.first().ok_or(FormatError::Missing(
        "seqkit requires at least one coordinate",
    ))?;
    let cut = subregion_type.and_then(|srt| {
        coord
            .rcv
            .iter()
            .rfind(|cut| cut.region.region_type.matches(srt))
    });
    Ok(cut
        .map(|cut| format!("{}:{}\n", cut.start + 1, cut.stop))
        .unwrap_or_default())
}

// Tab reports kept scalar labels verbatim except for these historical aliases.
// Recognizing more roles for extraction must not change old report labels.
fn tab_label(region_type: &RegionTypeValue) -> String {
    if let RegionTypeValue::Single(label) = region_type {
        let value = label.as_str();
        if !is_ontology_term(value)
            && !matches!(
                value,
                "atac" | "cDNA" | "crispr" | "dna" | "gDNA" | "hic" | "methyl"
            )
        {
            return value.to_owned();
        }
    }
    region_type.tool_label()
}

fn format_tab(indices: &[Coordinate]) -> String {
    let mut x = String::new();
    for coord in indices {
        for cut in &coord.rcv {
            x.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                coord.query_id,
                cut.region.name,
                tab_label(&cut.region.region_type),
                cut.start,
                cut.stop
            ));
        }
    }
    if x.ends_with('\n') {
        x.pop();
    }
    x
}
fn format_starsolo(indices: &[Coordinate]) -> Result<String, FormatError> {
    let mut bcs: Vec<String> = Vec::new();
    let mut umi: Vec<String> = Vec::new();
    for coord in indices {
        for cut in &coord.rcv {
            if cut.region.region_type.is_cell_or_nucleus_barcode() {
                bcs.push(format!(
                    "--soloCBstart {} --soloCBlen {}",
                    cut.start + 1,
                    cut.stop - cut.start
                ));
            } else if cut.region.region_type.is_molecule_barcode() {
                umi.push(format!(
                    "--soloUMIstart {} --soloUMIlen {}",
                    cut.start + 1,
                    cut.stop - cut.start
                ));
            }
        }
    }
    if let (Some(bc), Some(u)) = (bcs.first(), umi.first()) {
        Ok(format!("--soloType CB_UMI_Simple {bc} {u}"))
    } else {
        Err(FormatError::Missing(
            "starsolo requires a barcode and a UMI",
        ))
    }
}
fn format_simpleaf(indices: &[Coordinate]) -> Result<String, FormatError> {
    let mut out = String::new();
    for (idx, coord) in indices.iter().enumerate() {
        out.push_str(&format!("{}{{", idx + 1));
        let mut cuts = coord.rcv.iter().collect::<Vec<_>>();
        cuts.sort_by_key(|cut| cut.start);
        let mut cursor = 0;
        for cut in cuts {
            if cut.start == cut.stop {
                continue;
            }
            let role = &cut.region.region_type;
            let op = if role.is_cell_or_nucleus_barcode() {
                'b'
            } else if role.is_molecule_barcode() {
                'u'
            } else if role.is_transcript() {
                'r'
            } else {
                continue;
            };
            if cut.start < cursor || cut.stop < cut.start {
                return Err(FormatError::Unsupported(format!(
                    "simpleaf requires nonnegative, non-overlapping intervals for {}",
                    coord.query_id
                )));
            }
            // A technical interval may be absent from a filtered selection.
            if cut.start > cursor {
                out.push_str(&format!("x[{}]", cut.start - cursor));
            }
            out.push_str(&format!("{op}[{}]", cut.stop - cut.start));
            cursor = cut.stop;
        }
        out.push_str("x:}");
    }
    Ok(out)
}
fn format_zumis(indices: &[Coordinate]) -> String {
    let mut xl: Vec<String> = Vec::new();
    for coord in indices {
        let mut x = String::new();
        for cut in &coord.rcv {
            if cut.region.region_type.is_cell_or_nucleus_barcode() {
                x.push_str(&format!("- BCS({}-{})\n", cut.start + 1, cut.stop));
            } else if cut.region.region_type.is_molecule_barcode() {
                x.push_str(&format!("- UMI({}-{})\n", cut.start + 1, cut.stop));
            } else if cut.region.region_type.is_transcript() {
                x.push_str(&format!("- cDNA({}-{})\n", cut.start + 1, cut.stop));
            }
        }
        xl.push(x);
    }
    let mut out = xl.join("\n");
    if out.ends_with('\n') {
        out.pop();
    }
    out
}
fn format_chromap(indices: &[Coordinate]) -> Result<String, FormatError> {
    let mut bc_fqs = IndexSet::new();
    let mut bc_str = Vec::new();
    let mut gdna_fqs = IndexSet::new();
    let mut gdna_str = Vec::new();
    for coord in indices {
        let strand = if coord.strand == "pos" { "" } else { ":-" };
        for cut in &coord.rcv {
            if cut.region.region_type.is_cell_or_nucleus_barcode() {
                bc_fqs.insert(&coord.query_id);
                bc_str.push(format!("bc:{}:{}{strand}", cut.start, cut.stop - 1));
            } else if cut.region.region_type.is_genome() {
                gdna_fqs.insert(&coord.query_id);
                gdna_str.push(format!(
                    "r{}:{}:{}",
                    gdna_str.len() + 1,
                    cut.start,
                    cut.stop - 1
                ));
            }
        }
    }
    if bc_fqs.len() > 1 {
        return Err(FormatError::Unsupported(
            "chromap only supports barcodes from one fastq".into(),
        ));
    }
    if gdna_fqs.len() > 2 {
        return Err(FormatError::Unsupported(
            "chromap only supports genomic dna from two fastqs".into(),
        ));
    }
    if bc_fqs.is_empty() || gdna_fqs.len() < 2 {
        return Err(FormatError::Missing(
            "chromap requires one barcode and two genomic fastqs",
        ));
    }
    Ok(format!(
        "-1 {} -2 {} --barcode {} --read-format {},{}",
        gdna_fqs[0],
        gdna_fqs[1],
        bc_fqs[0],
        bc_str.join(","),
        gdna_str.join(",")
    ))
}

// Python needs the original two objects, not copies of the region trees.
pub(crate) fn compute_relative(
    cuts: &[RegionCoordinate],
) -> Result<Vec<(usize, usize, RegionCoordinate)>, FormatError> {
    let mut pairs = Vec::new();
    for (i, obj) in cuts.iter().enumerate() {
        for (j, fixed) in cuts.iter().enumerate() {
            pairs.push((i, j, obj.difference(fixed).ok_or(FormatError::Overlap)?));
        }
    }
    Ok(pairs)
}

pub(crate) fn matches_difference(
    obj: &RegionTypeValue,
    fixed: &RegionTypeValue,
    filter: &str,
) -> bool {
    !obj.matches(filter) && fixed.matches(filter)
}

fn linker_differences(
    cuts: &[RegionCoordinate],
) -> Result<Vec<RegionCoordinateDifference>, FormatError> {
    Ok(compute_relative(cuts)?
        .into_iter()
        .filter(|(i, j, _)| {
            matches_difference(
                &cuts[*i].region.region_type,
                &cuts[*j].region.region_type,
                "linker",
            )
        })
        .map(|(i, j, diff)| RegionCoordinateDifference::new(cuts[i].clone(), cuts[j].clone(), diff))
        .collect())
}

fn format_relative(indices: &[Coordinate]) -> Result<String, FormatError> {
    let mut output = String::new();
    for coord in indices {
        let mut filtered = linker_differences(&coord.rcv)?;
        filtered.sort_by_cached_key(|diff| diff.obj.region.region_type.tool_label());
        for diff in filtered {
            output.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                diff.obj.region.region_id,
                diff.fixed.region.region_id,
                diff.rgncdiff.start,
                diff.rgncdiff.stop,
                diff.loc
            ));
        }
    }
    Ok(output)
}

fn suffix(rev: bool, complement: bool) -> &'static str {
    match (rev, complement) {
        (false, false) => "f",
        (false, true) => "c",
        (true, false) => "r",
        (true, true) => "rc",
    }
}

pub(crate) fn format_splitcode_row(
    obj: &Region,
    diffs: &[RegionCoordinateDifference],
    idx: i64,
    rev: bool,
    complement: bool,
) -> (String, String) {
    let label = obj.region_type.tool_label();
    let suffix = suffix(rev, complement);
    let prefix = if complement { "~" } else { "" };
    let mut row = if label == "cdna" {
        let tag = format!("<{prefix}{suffix}_{}>", obj.region_id);
        match idx {
            0 => format!("0:0{tag}"),
            -1 => format!("{tag}0:-1"),
            _ => tag,
        }
    } else {
        format!("<{prefix}{suffix}_{label}[{}]>", obj.min_len)
    };

    // Use the first closest linker on each side. Reversing swaps the sides.
    for side in ["+", "-"] {
        let Some(nearest) = diffs
            .iter()
            .filter(|d| d.loc == side && d.fixed.region.region_type.is_linker())
            .min_by_key(|d| d.rgncdiff.region.min_len)
        else {
            continue;
        };
        let gap = nearest.rgncdiff.region.min_len;
        let distance = if gap == 0 {
            String::new()
        } else {
            gap.to_string()
        };
        let anchor = format!("{{{}{suffix}}}", nearest.fixed.region.region_id);
        if (side == "+") != rev {
            row = format!("{anchor}{distance}{row}");
        } else {
            row = format!("{row}{distance}{anchor}");
        }
    }
    (label, row)
}

fn format_splitcode(indices: &[Coordinate]) -> Result<String, FormatError> {
    let mut output = String::new();
    for coord in indices {
        // Both grouping steps preserve the order of first occurrence.
        let mut groups: IndexMap<String, Vec<RegionCoordinateDifference>> = IndexMap::new();
        for diff in linker_differences(&coord.rcv)? {
            groups
                .entry(diff.obj.region.region_id.clone())
                .or_default()
                .push(diff);
        }
        groups.retain(|_, diffs| {
            matches!(
                diffs[0].obj.region.region_type.tool_label().as_str(),
                "umi" | "barcode" | "cdna"
            )
        });
        for rev in [false, true] {
            for complement in [false, true] {
                let mut rows: IndexMap<String, Vec<String>> = IndexMap::new();
                for i in 0..groups.len() {
                    let diffs = &groups[if rev { groups.len() - 1 - i } else { i }];
                    let idx = if i + 1 == groups.len() { -1 } else { i as i64 };
                    let (label, row) =
                        format_splitcode_row(&diffs[0].obj.region, diffs, idx, rev, complement);
                    rows.entry(label).or_default().push(row);
                }
                for rows in rows.values() {
                    output.push_str(&format!("@extract {}\n", rows.join(",")));
                }
            }
        }
    }

    for coord in indices {
        output.push_str("groups\tids\ttags\tdistances\tlocations\n");
        let linkers = coord
            .rcv
            .iter()
            .filter(|cut| cut.region.region_type.is_linker());
        for (i, cut) in linkers.enumerate() {
            let seq = &cut.region.sequence;
            let comp = utils::complement_seq(seq);
            let rev: String = seq.chars().rev().collect();
            let rc: String = comp.chars().rev().collect();
            for (suffix, tag) in [("f", seq), ("c", &comp), ("r", &rev), ("rc", &rc)] {
                output.push_str(&format!(
                    "group{}\t{}{suffix}\t{tag}\t3:3:3\t0:0:0\n",
                    i + 1,
                    cut.region.name
                ));
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::load_spec;

    fn dogma_spec() -> Assay {
        load_spec(&PathBuf::from("tests/fixtures/spec.yaml"))
    }

    #[test]
    fn test_index_by_reads() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let indices = get_index_by_reads(&spec, &modality).unwrap();
        assert_eq!(indices.len(), 2); // RNA has 2 reads: rna_R1, rna_R2
        assert_eq!(indices[0].query_id, "rna_R1");
        assert_eq!(indices[1].query_id, "rna_R2");
        // R1 has barcode + UMI = 2 regions, R2 has cDNA = 1 region
        assert_eq!(indices[0].rcv.len(), 2);
        assert_eq!(indices[1].rcv.len(), 1);
    }

    #[test]
    fn test_index_by_read_ids() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let rna_reads = spec.get_seqspec("rna");
        assert!(!rna_reads.is_empty());
        let read_ids: Vec<String> = vec![rna_reads[0].read_id.clone()];
        let indices = get_index_by_read_ids(&spec, &modality, &read_ids).unwrap();
        assert_eq!(indices.len(), 1);
        assert!(!indices[0].rcv.is_empty());
    }

    #[test]
    fn test_index_by_regions() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let indices = get_index_by_regions(&spec, &modality).unwrap();
        assert_eq!(indices.len(), 1);
        assert_eq!(indices[0].query_id, "rna");
        assert_eq!(indices[0].query_type, "Region");
        // RNA library has 5 leaf regions
        assert_eq!(indices[0].rcv.len(), 5);
    }

    #[test]
    fn seq_well_legacy_barcode_is_selectable_without_relabeling_tab() {
        let spec = crate::utils::load_spec_path(std::path::Path::new(
            "docs/examples/assays/seq_well_s3.spec.yaml",
        ))
        .unwrap();
        let reads = get_index_by_reads(&spec, "RNA").unwrap();
        let r1 = &reads[..1];
        assert!(format_tab(r1).contains("\tcell_bc\tcell_bc\t37\t49\n"));
        assert_eq!(format_kallisto_bus(r1, false), "0,37,49:0,49,57:0,155,250");
        assert_eq!(
            format_simpleaf(r1).unwrap(),
            "1{x[37]b[12]u[8]x[98]r[95]x:}"
        );
    }

    #[test]
    fn test_format_tab() {
        let indices = rna_indices();
        let result = format_index(&indices, "tab", &None);
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "rna_R1\tCell Barcode\tbarcode\t0\t16");
        assert_eq!(lines[1], "rna_R1\tumi\tumi\t16\t28");
        assert_eq!(lines[2], "rna_R2\tcdna\tcdna\t0\t102");
    }

    #[test]
    fn test_format_kb() {
        let indices = rna_indices();
        let result = format_index(&indices, "kb", &None);
        assert_eq!(result, "0,0,16:0,16,28:1,0,102");
    }

    #[test]
    fn test_seqspec_index_dispatch() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let ids: Vec<String> = vec![];
        let idtype = "read".to_string();
        let rev = false;
        let indices = seqspec_index(&spec, &modality, &ids, &idtype, &rev);
        assert_eq!(indices.len(), 2);
        assert_eq!(indices[0].query_id, "rna_R1");
        assert_eq!(indices[1].query_id, "rna_R2");
    }

    // ---- Format function tests ----

    fn rna_indices() -> Vec<Coordinate> {
        let spec = dogma_spec();
        get_index_by_reads(&spec, "rna").unwrap()
    }

    #[test]
    fn test_format_starsolo() {
        let indices = rna_indices();
        let result = format_index(&indices, "starsolo", &None);
        assert_eq!(
            result,
            "--soloType CB_UMI_Simple --soloCBstart 1 --soloCBlen 16 --soloUMIstart 17 --soloUMIlen 12"
        );
    }

    #[test]
    fn test_format_simpleaf() {
        let indices = rna_indices();
        let result = format_index(&indices, "simpleaf", &None);
        assert_eq!(result, "1{b[16]u[12]x:}2{r[102]x:}");
    }

    #[test]
    fn simpleaf_skips_unselected_bases_in_read_coordinates() {
        let mut indices = rna_indices();
        // R1 has an internal gap; R2 retains the TAP-seq inner primer.
        indices[0].rcv[1].start = 22;
        indices[0].rcv[1].stop = 34;
        let r2 = &mut indices[1];
        let mut primer = r2.rcv[0].region.clone();
        primer.region_type = RegionTypeValue::from("RGN:technical:primer");
        r2.rcv[0].start = 21;
        r2.rcv[0].stop = 58;
        r2.rcv.insert(0, RegionCoordinate::new(primer, 0, 21));
        let expected = "1{b[16]x[6]u[12]x:}2{x[21]r[37]x:}";
        assert_eq!(
            try_format_index(&indices, "simpleaf", None).unwrap(),
            expected
        );

        // Removing the primer from the selection must not move the transcript.
        indices[1].rcv.remove(0);
        assert_eq!(
            try_format_index(&indices, "simpleaf", None).unwrap(),
            expected
        );
    }

    #[test]
    fn simpleaf_rejects_overlapping_extractions() {
        let mut indices = rna_indices();
        indices[0].rcv[1].start = 15;
        assert!(matches!(
            try_format_index(&indices, "simpleaf", None),
            Err(FormatError::Unsupported(_))
        ));
    }

    #[test]
    fn test_format_zumis() {
        let indices = rna_indices();
        let result = format_index(&indices, "zumis", &None);
        assert!(result.contains("BCS(1-16)"));
        assert!(result.contains("UMI(17-28)"));
        assert!(result.contains("cDNA(1-102)"));
    }

    #[test]
    fn test_format_kb_single() {
        let indices = rna_indices();
        let result = format_index(&indices, "kb-single", &None);
        // kb-single selects only the longest feature read
        assert_eq!(result, "0,0,16:0,16,28:1,0,102");
    }

    #[test]
    fn test_format_fgbio() {
        let indices = rna_indices();
        let result = format_index(&indices, "fgbio", &None);
        assert_eq!(result, "16C12M 102T");

        let spec = dogma_spec();
        let atac_indices = get_index_by_read_ids(
            &spec,
            "atac",
            &[
                "atac_R1".to_string(),
                "atac_R2".to_string(),
                "atac_R3".to_string(),
            ],
        )
        .unwrap();
        let atac_result = format_index(&atac_indices, "fgbio", &None);
        assert_eq!(atac_result, "53T 8S16C 53T");
    }

    #[test]
    fn test_format_fgbio_index7_fixture() {
        let spec = load_spec(&PathBuf::from("tests/fixtures/fgbio_index7/spec.yaml"));
        let indices = get_index_by_read_ids(&spec, "rna", &["I1".to_string()]).unwrap();
        let result = format_index(&indices, "fgbio", &None);
        assert_eq!(result, "4B");
    }

    #[test]
    fn test_index_by_files() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let indices = get_index_by_files(&spec, &modality).unwrap();
        assert!(!indices.is_empty());
        for coord in &indices {
            assert_eq!(coord.query_type, "File");
        }
    }

    #[test]
    fn test_index_by_region_ids() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let lib = spec.get_libspec("rna").unwrap();
        let region_id = lib.region_id.clone();
        let indices = get_index_by_region_ids(&spec, &modality, &[region_id]).unwrap();
        assert_eq!(indices.len(), 1);
        assert_eq!(indices[0].query_type, "Region");
    }

    #[test]
    fn test_index_different_modalities() {
        let spec = dogma_spec();
        for modality in ["rna", "atac", "protein", "tag"] {
            let m = modality.to_string();
            let indices = get_index_by_reads(&spec, &m).unwrap();
            assert!(
                !indices.is_empty(),
                "modality {} should have indices",
                modality
            );
        }
    }

    #[test]
    fn test_filter_index_no_overlap() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let indices = get_index_by_reads(&spec, &modality).unwrap();
        let orig_count: usize = indices.iter().map(|i| i.rcv.len()).sum();
        let filtered = filter_index_no_overlap(indices).unwrap();
        // Non-overlapping DOGMA RNA reads should be unchanged.
        let filt_count: usize = filtered.iter().map(|i| i.rcv.len()).sum();
        assert_eq!(filt_count, orig_count);
    }

    #[test]
    fn zero_offset_mates_compare_bases_not_region_ids() {
        let spec = load_spec(&PathBuf::from(
            "tests/fixtures/check_overlap_warning/spec.yaml",
        ));
        let mut indices = get_index_by_reads(&spec, "rna").unwrap();
        // Keep the barcode in both reads. R1 starts at its left edge, R2 at its right.
        for coord in &mut indices {
            coord.rcv.retain(|cut| cut.region.region_id == "barcode");
            let cut = &mut coord.rcv[0];
            cut.stop = cut.start + 1;
        }
        let keep_both = vec![vec![true], vec![true]];
        assert_eq!(non_overlapping(&indices).unwrap(), keep_both);
        indices[0].rcv[0].stop = 3;
        assert_eq!(non_overlapping(&indices).unwrap(), keep_both);
        indices[1].rcv[0].stop += 1;
        assert!(non_overlapping(&indices).unwrap_err().contains("partial"));
        indices[1].rcv[0].region.min_len = 2;
        assert!(non_overlapping(&indices).unwrap_err().contains("uncertain"));
    }

    #[test]
    fn test_filter_index_no_overlap_removes_regions_seen_in_earlier_reads() {
        let spec = load_spec(&PathBuf::from(
            "tests/fixtures/check_overlap_warning/spec.yaml",
        ));
        let modality = "rna".to_string();
        let indices = get_index_by_reads(&spec, &modality).unwrap();
        let filtered = filter_index_no_overlap(indices).unwrap();

        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].query_id, "rna_R1");
        assert_eq!(filtered[0].rcv.len(), 2);
        assert_eq!(
            filtered[0]
                .rcv
                .iter()
                .map(|region| region.region.region_id.clone())
                .collect::<Vec<_>>(),
            vec!["barcode".to_string(), "umi".to_string()]
        );
        assert_eq!(filtered[1].query_id, "rna_R2");
        assert_eq!(filtered[1].rcv.len(), 0);
    }

    #[test]
    fn test_index_dispatch_file_selector() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let ids: Vec<String> = vec![];
        let idtype = "file".to_string();
        let rev = false;
        let indices = seqspec_index(&spec, &modality, &ids, &idtype, &rev);
        assert!(!indices.is_empty());
    }

    #[test]
    fn test_index_dispatch_region_with_ids() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let lib = spec.get_libspec("rna").unwrap();
        let ids = vec![lib.region_id.clone()];
        let idtype = "region".to_string();
        let rev = false;
        let indices = seqspec_index(&spec, &modality, &ids, &idtype, &rev);
        assert_eq!(indices.len(), 1);
    }

    #[test]
    #[should_panic(expected = "fgbio only supports read or file selectors")]
    fn test_format_fgbio_rejects_region_selector() {
        let spec = dogma_spec();
        let modality = "rna".to_string();
        let lib = spec.get_libspec("rna").unwrap();
        let indices =
            get_index_by_region_ids(&spec, &modality, std::slice::from_ref(&lib.region_id))
                .unwrap();
        let _ = format_index(&indices, "fgbio", &None);
    }
}

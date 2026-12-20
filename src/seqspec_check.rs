use crate::auth::RemoteAccess;
use crate::models::assay::Assay;
use crate::models::region::Region;
use crate::models::region_type::{
    is_ontology_term, is_valid_ontology_term, known_region_type_terms, UNKNOWN_REGION_TYPE,
};
use crate::utils;
use clap::Args;
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Debug, Args)]
pub struct CheckArgs {
    #[clap(short, long, help = "Path to output file", value_name = "OUT")]
    output: Option<PathBuf>,

    #[clap(
        short,
        long,
        help = "Skip checks",
        value_name = "SKIP",
        default_value = None,
        value_parser = ["external", "igvf", "igvf_onlist_skip", "structural"],
    )]
    skip: Option<String>,

    /// Treat unregistered RGN identifiers as errors instead of warnings.
    #[clap(long)]
    strict_ontology: bool,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    auth_profile: Option<String>,

    #[clap(help = "Path or URL to sequencing specification YAML", required = true)]
    yaml: String,
}

pub fn run_check(args: &CheckArgs) -> Vec<ErrorObj> {
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    validate_check_args(args, &remote_access);
    let spec = utils::load_spec_source(&args.yaml, &remote_access).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });
    let spec_base = utils::spec_base_from_source(&args.yaml);
    let errors = seqspec_check_with_options(
        &spec,
        args.skip.as_deref(),
        spec_base.as_deref(),
        &remote_access,
        args.strict_ontology,
    )
    .unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });

    if let Some(out) = &args.output {
        let mut f = fs::File::create(out).unwrap();
        for (idx, e) in errors.iter().enumerate() {
            writeln!(f, "{}", format_error(e, idx + 1)).unwrap();
        }
    } else {
        for (idx, e) in errors.iter().enumerate() {
            println!("{}", format_error(e, idx + 1));
        }
    }
    if has_error_diagnostics(&errors) {
        std::process::exit(1);
    }
    errors
}

fn validate_check_args(args: &CheckArgs, remote_access: &RemoteAccess) {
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

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ErrorObj {
    pub severity: String,
    pub error_type: String,
    pub error_message: String,
    pub error_object: String,
}

fn format_error(e: &ErrorObj, idx: usize) -> String {
    format!("[{} {}] {}", e.severity, idx, e.error_message)
}

fn has_error_diagnostics(errors: &[ErrorObj]) -> bool {
    errors.iter().any(|error| error.severity == "error")
}

pub fn seqspec_check(spec: &Assay, filter_type: Option<&str>, spec_path: &Path) -> Vec<ErrorObj> {
    seqspec_check_with_remote_access(spec, filter_type, spec_path, &RemoteAccess::anonymous())
        .unwrap()
}

pub fn seqspec_check_with_remote_access(
    spec: &Assay,
    filter_type: Option<&str>,
    spec_path: &Path,
    remote_access: &RemoteAccess,
) -> anyhow::Result<Vec<ErrorObj>> {
    let spec_base = spec_path.parent();
    seqspec_check_with_remote_access_from_base(spec, filter_type, spec_base, remote_access)
}

pub fn seqspec_check_with_remote_access_from_base(
    spec: &Assay,
    filter_type: Option<&str>,
    spec_base: Option<&Path>,
    remote_access: &RemoteAccess,
) -> anyhow::Result<Vec<ErrorObj>> {
    seqspec_check_with_options(spec, filter_type, spec_base, remote_access, false)
}

/// As above, optionally requiring explicit RGN identifiers to be registered.
pub fn seqspec_check_with_options(
    spec: &Assay,
    filter_type: Option<&str>,
    spec_base: Option<&Path>,
    remote_access: &RemoteAccess,
    strict_ontology: bool,
) -> anyhow::Result<Vec<ErrorObj>> {
    anyhow::ensure!(
        !(strict_ontology && filter_type == Some("structural")),
        "--strict-ontology cannot be combined with --skip structural"
    );
    let mut errors = check_local(spec, strict_ontology);
    if filter_type == Some("external") {
        return Ok(errors);
    }
    errors.extend(check_resources(
        spec,
        spec_base,
        |url| {
            if url.is_empty() {
                Ok(false)
            } else {
                remote_access.url_exists(url)
            }
        },
        |name| name,
    )?);
    if let Some(ft) = filter_type {
        errors = filter_errors(errors, ft);
    }
    Ok(errors)
}

/// All error_type values produced by structural (non-filesystem) checks.
const STRUCTURAL_CHECK_TYPES: &[&str] = &[
    "check_region_types",
    "check_unique_modalities",
    "check_region_ids_modalities",
    "check_unique_read_ids",
    "check_unique_read_primer_strand_pairs",
    "check_unique_region_ids",
    "check_read_modalities",
    "check_primer_ids_in_region_ids",
    "check_primer_regions",
    "check_sequence_types",
    "check_region_lengths",
    "check_sequence_lengths",
    "check_read_lengths",
    "check_read_file_count",
    "check_region_against_subregion_length",
    "check_region_against_subregion_sequence",
    "check_read_length_against_library",
    "check_overlapping_read_regions",
];

fn filter_errors(errors: Vec<ErrorObj>, filter_type: &str) -> Vec<ErrorObj> {
    if filter_type == "structural" {
        return errors
            .into_iter()
            .filter(|e| !STRUCTURAL_CHECK_TYPES.contains(&e.error_type.as_str()))
            .collect();
    }

    let igvf_filters = vec![
        ("check_schema", "lib_struct"),
        ("check_schema", "library_protocol"),
        ("check_schema", "library_kit"),
        ("check_schema", "sequence_protocol"),
        ("check_schema", "sequence_kit"),
        ("check_schema", "md5"),
    ];
    let igvf_onlist_skip_filters = {
        let mut v = igvf_filters.clone();
        v.push(("check_onlist_files_exist", "onlist"));
        v
    };
    let filters = match filter_type {
        "igvf" => igvf_filters,
        "igvf_onlist_skip" => igvf_onlist_skip_filters,
        _ => vec![],
    };
    if filters.is_empty() {
        return errors;
    }
    errors
        .into_iter()
        .filter(|e| {
            !filters
                .iter()
                .any(|(t, o)| e.error_type == *t && e.error_object.trim_matches('\'') == *o)
        })
        .collect()
}

/// Run structural checks only, without schema validation or external resource checks.
pub fn seqspec_check_structural(spec: &Assay) -> Vec<ErrorObj> {
    seqspec_check_structural_with_ontology(spec, false)
}

/// Run structural checks with an optional registry requirement for explicit RGN IDs.
pub fn seqspec_check_structural_with_ontology(
    spec: &Assay,
    strict_ontology: bool,
) -> Vec<ErrorObj> {
    let mut errors: Vec<ErrorObj> = Vec::new();
    let mut idx = 0usize;

    macro_rules! run {
        ($f:ident, $errors:expr) => {{
            let (e2, _i2) = $f(spec, $errors, idx);
            e2
        }};
    }

    if let Err(message) = spec.validate_read_version() {
        push_error(&mut errors, &mut idx, "check_read_lengths", message, "read");
    }
    let (errors, _) = check_region_types(spec, errors, idx, strict_ontology);
    let errors = run!(check_unique_modalities, errors);
    let errors = run!(check_region_ids_modalities, errors);
    let errors = run!(check_unique_read_ids, errors);
    let errors = run!(check_unique_read_primer_strand_pairs, errors);
    let errors = run!(check_unique_region_ids, errors);
    let errors = run!(check_read_modalities, errors);
    let errors = run!(check_primer_ids_in_region_ids, errors);
    let errors = run!(check_primer_regions, errors);
    let errors = run!(check_sequence_types, errors);
    let errors = run!(check_region_lengths, errors);
    let errors = run!(check_sequence_lengths, errors);
    let errors = run!(check_read_lengths, errors);
    let errors = run!(check_read_file_count, errors);
    let errors = run!(check_region_against_subregion_length, errors);
    let errors = run!(check_region_against_subregion_sequence, errors);
    let errors = run!(check_read_length_against_library, errors);
    run!(check_overlapping_read_regions, errors)
}

/// Run schema and structural checks without accessing onlist or read resources.
pub fn seqspec_check_without_external(spec: &Assay) -> Vec<ErrorObj> {
    check_local(spec, false)
}

fn check_local(spec: &Assay, strict_ontology: bool) -> Vec<ErrorObj> {
    let (mut errors, _) = check_schema(spec, Vec::new(), 0);
    errors.extend(seqspec_check_structural_with_ontology(
        spec,
        strict_ontology,
    ));
    errors
}

/// Use the caller's transport so each frontend retains its authentication and error handling.
pub(crate) fn check_resources<E>(
    spec: &Assay,
    spec_base: Option<&Path>,
    exists: impl Fn(&str) -> Result<bool, E>,
    gzip_label: fn(&str) -> &str,
) -> Result<Vec<ErrorObj>, E> {
    let (errors, idx) =
        check_onlist_files_exist(spec, Vec::new(), 0, spec_base, &exists, gzip_label)?;
    let (errors, _) = check_read_files_exist(spec, errors, idx, spec_base, &exists)?;
    Ok(errors)
}

fn push_diagnostic(
    errors: &mut Vec<ErrorObj>,
    idx: &mut usize,
    severity: &str,
    et: &str,
    msg: String,
    obj: &str,
) {
    errors.push(ErrorObj {
        severity: severity.to_string(),
        error_type: et.to_string(),
        error_message: msg,
        error_object: obj.to_string(),
    });
    *idx += 1;
}

fn push_error(errors: &mut Vec<ErrorObj>, idx: &mut usize, et: &str, msg: String, obj: &str) {
    push_diagnostic(errors, idx, "error", et, msg, obj);
}

fn push_warning(errors: &mut Vec<ErrorObj>, idx: &mut usize, et: &str, msg: String, obj: &str) {
    push_diagnostic(errors, idx, "warning", et, msg, obj);
}

pub(crate) fn check_region_types(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
    strict_ontology: bool,
) -> (Vec<ErrorObj>, usize) {
    fn visit(
        region: &Region,
        parent: &str,
        errors: &mut Vec<ErrorObj>,
        idx: &mut usize,
        unregistered_severity: &str,
    ) {
        let location = format!("{}/{}", parent, region.region_id);
        let values: std::collections::BTreeSet<_> =
            region.region_type.values().into_iter().collect();
        for value in &values {
            if !is_ontology_term(value) {
                continue;
            }
            let (severity, message) = if !is_valid_ontology_term(value) {
                (
                    "error",
                    format!(
                        "Malformed ontology term '{}' in region '{}'; expected RGN:<role>:<target>",
                        value, location
                    ),
                )
            } else if !known_region_type_terms().contains(*value) {
                (
                    unregistered_severity,
                    format!("Unrecognized ontology term '{value}' in region '{location}'; review against the assay and registry version"),
                )
            } else if *value == UNKNOWN_REGION_TYPE {
                if values.len() > 1 {
                    (
                        "error",
                        format!(
                            "Unclassified ontology term must stand alone in region '{}'",
                            location
                        ),
                    )
                } else {
                    (
                        "warning",
                        format!(
                            "Unclassified role in region '{}'; annotation remains unresolved",
                            location
                        ),
                    )
                }
            } else {
                continue;
            };
            push_diagnostic(
                errors,
                idx,
                severity,
                "check_region_types",
                message,
                "region_type",
            );
        }
        for child in &region.regions {
            visit(child, &location, errors, idx, unregistered_severity);
        }
    }
    let severity = if strict_ontology { "error" } else { "warning" };
    for region in &spec.library_spec {
        visit(region, "library_spec", &mut errors, &mut idx, severity);
    }
    (errors, idx)
}

static SCHEMA: LazyLock<serde_json::Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("schema/seqspec.schema.json"))
        .expect("bundled seqspec schema must be valid JSON")
});

pub(crate) fn schema_errors(
    instance: &serde_json::Value,
) -> impl Iterator<Item = jsonschema::ValidationError<'_>> {
    static VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        jsonschema::validator_for(&SCHEMA).expect("invalid bundled seqspec schema")
    });
    VALIDATOR.iter_errors(instance).map(|mut error| {
        // Compiled patterns expand \s into literal tabs and newlines. Report
        // the original constraint, not the regex engine's internal form.
        if let jsonschema::error::ValidationErrorKind::Pattern { pattern } = &mut error.kind {
            if let Some(serde_json::Value::String(original)) =
                SCHEMA.pointer(error.schema_path.as_str())
            {
                pattern.clone_from(original);
            }
        }
        error
    })
}

fn check_schema(spec: &Assay, mut errors: Vec<ErrorObj>, mut idx: usize) -> (Vec<ErrorObj>, usize) {
    let instance = serde_json::to_value(spec).expect("Assay must serialize as JSON");
    for error in schema_errors(&instance) {
        // Convert instance path (JSON Pointer) to bracket notation like Python's
        let pointer = format!("{}", error.instance_path);
        let bracket_path = if pointer.is_empty() {
            "spec".to_string()
        } else {
            let parts: String = pointer
                .trim_start_matches('/')
                .split('/')
                .map(|seg| {
                    if seg.chars().all(|c| c.is_ascii_digit()) {
                        format!("[{}]", seg)
                    } else {
                        format!("[\"{}\"]", seg)
                    }
                })
                .collect();
            format!("spec{}", parts)
        };
        let msg = format!("{} in {}", error, bracket_path);
        let last_obj = if bracket_path == "spec" {
            "spec".to_string()
        } else {
            // Extract last segment without brackets/quotes
            let seg = bracket_path.rsplit('[').next().unwrap_or("spec");
            seg.trim_end_matches(']').trim_matches('"').to_string()
        };
        errors.push(ErrorObj {
            severity: "error".to_string(),
            error_type: "check_schema".to_string(),
            error_message: msg,
            error_object: last_obj,
        });
        idx += 1;
    }
    (errors, idx)
}

fn check_unique_modalities(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    let set: HashSet<_> = spec.modalities.iter().collect();
    if set.len() != spec.modalities.len() {
        push_error(
            &mut errors,
            &mut idx,
            "check_unique_modalities",
            format!("modalities [{}] are not unique", spec.modalities.join(", ")),
            "modalities",
        );
    }
    (errors, idx)
}

fn check_region_ids_modalities(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    let region_ids: Vec<_> = spec
        .library_spec
        .iter()
        .map(|r| r.region_id.as_str())
        .collect();
    if region_ids != spec.modalities {
        push_error(
            &mut errors,
            &mut idx,
            "check_region_ids_modalities",
            format!(
                "Top-level region IDs {region_ids:?} must match modalities {:?} in order",
                spec.modalities
            ),
            "region",
        );
    }
    (errors, idx)
}

fn check_onlist_files_exist<E>(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
    spec_base: Option<&Path>,
    exists: &impl Fn(&str) -> Result<bool, E>,
    gzip_label: fn(&str) -> &str,
) -> Result<(Vec<ErrorObj>, usize), E> {
    let onlists = spec
        .library_spec
        .iter()
        .flat_map(Region::get_onlist_regions)
        .filter_map(|region| region.onlist);
    for ol in onlists {
        match ol.urltype.as_str() {
            "local" => {
                let locator = match utils::local_onlist_locator(&ol) {
                    Ok(locator) => locator,
                    Err(err) => {
                        push_error(
                            &mut errors,
                            &mut idx,
                            "check_onlist_files_exist",
                            err,
                            "onlist",
                        );
                        continue;
                    }
                };
                let p = PathBuf::from(locator);
                if spec_base.is_none() && !p.is_absolute() {
                    push_error(
                        &mut errors,
                        &mut idx,
                        "check_onlist_files_exist",
                        format!(
                            "cannot resolve local onlist '{}' without a local seqspec source",
                            ol.filename
                        ),
                        "onlist",
                    );
                    continue;
                }
                let base = spec_base.unwrap_or_else(|| Path::new(""));
                let compressed = locator.ends_with(".gz");
                if !base.join(&p).exists()
                    && (compressed || !base.join(format!("{locator}.gz")).exists())
                {
                    let name = if compressed {
                        gzip_label(&ol.filename)
                    } else {
                        &ol.filename
                    };
                    push_error(
                        &mut errors,
                        &mut idx,
                        "check_onlist_files_exist",
                        format!("{name} does not exist"),
                        "onlist",
                    );
                }
            }
            "http" | "https" | "ftp" if !exists(&ol.url)? => {
                push_error(
                    &mut errors,
                    &mut idx,
                    "check_onlist_files_exist",
                    format!("{} does not exist", ol.filename),
                    "onlist",
                );
            }
            _ => {}
        }
    }
    Ok((errors, idx))
}

fn check_unique_read_ids(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    let mut seen: HashSet<String> = HashSet::new();
    for read in &spec.sequence_spec {
        if !seen.insert(read.read_id.clone()) {
            push_error(
                &mut errors,
                &mut idx,
                "check_unique_read_ids",
                format!("read_id '{}' is not unique across all reads", read.read_id),
                "read",
            );
        }
    }
    (errors, idx)
}

fn check_read_files_exist<E>(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
    spec_base: Option<&Path>,
    exists: &impl Fn(&str) -> Result<bool, E>,
) -> Result<(Vec<ErrorObj>, usize), E> {
    for read in &spec.sequence_spec {
        for f in &read.files {
            match f.urltype.as_str() {
                "local" => {
                    let locator = match utils::local_resource_url(&f.url, &f.filename, "file") {
                        Ok(locator) => locator,
                        Err(err) => {
                            push_error(
                                &mut errors,
                                &mut idx,
                                "check_read_files_exist",
                                err,
                                "file",
                            );
                            continue;
                        }
                    };
                    let p = PathBuf::from(locator);
                    if spec_base.is_none() && !p.is_absolute() {
                        push_error(
                            &mut errors,
                            &mut idx,
                            "check_read_files_exist",
                            format!(
                                "cannot resolve local file '{}' without a local seqspec source",
                                f.filename
                            ),
                            "file",
                        );
                        continue;
                    }
                    let full = if let Some(base) = spec_base {
                        if p.is_absolute() {
                            p.clone()
                        } else {
                            base.join(&p)
                        }
                    } else {
                        p.clone()
                    };
                    if !full.exists() {
                        push_error(
                            &mut errors,
                            &mut idx,
                            "check_read_files_exist",
                            format!("{} does not exist", f.filename),
                            "file",
                        );
                    }
                }
                "http" | "https" | "ftp" if !exists(&f.url)? => {
                    push_error(
                        &mut errors,
                        &mut idx,
                        "check_read_files_exist",
                        format!("{} does not exist", f.filename),
                        "file",
                    );
                }
                _ => {}
            }
        }
    }
    Ok((errors, idx))
}

fn check_unique_read_primer_strand_pairs(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for read in &spec.sequence_spec {
        let key = (read.primer_id.clone(), read.strand.clone());
        if !seen.insert(key) {
            push_error(
                &mut errors,
                &mut idx,
                "check_unique_read_primer_strand_pairs",
                format!(
                    "primer_id '{}' and strand '{}' tuple is not unique across all reads",
                    read.primer_id, read.strand
                ),
                "read",
            );
        }
    }
    (errors, idx)
}

fn check_unique_region_ids(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    let mut rids: HashSet<String> = HashSet::new();
    for lib in &spec.library_spec {
        for r in lib.get_leaves() {
            if !rids.insert(r.region_id.clone()) {
                push_error(
                    &mut errors,
                    &mut idx,
                    "check_unique_region_ids",
                    format!(
                        "region_id '{}' is not unique across all regions",
                        r.region_id
                    ),
                    "region",
                );
            }
        }
    }
    (errors, idx)
}

fn check_read_modalities(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    let modes: HashSet<String> = spec.modalities.iter().cloned().collect();
    for read in &spec.sequence_spec {
        if !modes.contains(&read.modality) {
            push_error(
                &mut errors,
                &mut idx,
                "check_read_modalities",
                format!(
                    "read '{}' modality '{}' does not exist in the modalities",
                    read.read_id, read.modality
                ),
                "read",
            );
        }
    }
    (errors, idx)
}

fn check_primer_ids_in_region_ids(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    for read in &spec.sequence_spec {
        let Some(lib) = spec.get_libspec(&read.modality) else {
            continue;
        };
        if lib.get_region_by_id(&read.primer_id).is_empty() {
            push_error(
                &mut errors,
                &mut idx,
                "check_primer_ids_in_region_ids",
                format!(
                    "'{}' primer_id '{}' does not exist in the library_spec for '{}'",
                    read.read_id, read.primer_id, read.modality
                ),
                "read",
            );
        }
    }
    (errors, idx)
}

fn check_primer_regions(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    for read in &spec.sequence_spec {
        let Some(libspec) = spec.get_libspec(&read.modality) else {
            continue;
        };
        let primer = libspec.get_region_by_id(&read.primer_id).into_iter().next();
        let Some(primer) = primer else {
            continue;
        };

        let ghost = primer.min_len == 0 && primer.max_len == 0 && primer.sequence.is_empty();
        let concrete_fixed = primer.sequence_type == "fixed"
            && !primer.sequence.is_empty()
            && primer
                .sequence
                .chars()
                .all(|base| matches!(base.to_ascii_uppercase(), 'A' | 'C' | 'G' | 'T'));

        if !ghost && !concrete_fixed {
            push_warning(
                &mut errors,
                &mut idx,
                "check_primer_regions",
                format!(
                    "read '{}' primer_id '{}' references a region that is neither a concrete fixed A/C/G/T sequence nor a zero-length empty anchor",
                    read.read_id, read.primer_id
                ),
                "read",
            );
        }
    }

    (errors, idx)
}

fn check_sequence_types(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    fn recurse(r: &Region, errors: &mut Vec<ErrorObj>, idx: &mut usize) {
        if r.sequence_type == "fixed" && !r.regions.is_empty() {
            push_error(
                errors,
                idx,
                "check_sequence_types",
                format!(
                    "'{}' sequence_type is 'fixed' and contains subregions",
                    r.region_id
                ),
                "region",
            );
        }
        if r.sequence_type == "joined" && r.regions.is_empty() {
            push_error(
                errors,
                idx,
                "check_sequence_types",
                format!(
                    "'{}' sequence_type is 'joined' and does not contain subregions",
                    r.region_id
                ),
                "region",
            );
        }
        if r.sequence_type == "random" && !r.regions.is_empty() {
            push_error(
                errors,
                idx,
                "check_sequence_types",
                format!(
                    "'{}' sequence_type is 'random' and contains subregions",
                    r.region_id
                ),
                "region",
            );
        }
        if r.sequence_type == "random" {
            let all_x = !r.sequence.is_empty() && r.sequence.chars().all(|c| c == 'X');
            let len_ok = (r.min_len..=r.max_len).contains(&(r.sequence.chars().count() as i64));
            if !(all_x && len_ok) {
                push_error(
                    errors,
                    idx,
                    "check_sequence_types",
                    format!(
                        "'{}' sequence_type is 'random' and sequence is not all X's",
                        r.region_id
                    ),
                    "region",
                );
            }
        }
        if r.sequence_type == "onlist" && r.onlist.is_none() {
            push_error(
                errors,
                idx,
                "check_sequence_types",
                format!(
                    "'{}' sequence_type is 'onlist' and does not have an onlist object",
                    r.region_id
                ),
                "region",
            );
        }
        for c in &r.regions {
            recurse(c, errors, idx);
        }
    }
    for lib in &spec.library_spec {
        recurse(lib, &mut errors, &mut idx);
    }
    (errors, idx)
}

fn check_region_lengths(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    fn recurse(r: &Region, errors: &mut Vec<ErrorObj>, idx: &mut usize) {
        for c in &r.regions {
            recurse(c, errors, idx);
        }
        if r.max_len < r.min_len {
            push_error(
                errors,
                idx,
                "check_region_lengths",
                format!("'{}' max_len is less than min_len", r.region_id),
                "region",
            );
        }
    }
    for lib in &spec.library_spec {
        recurse(lib, &mut errors, &mut idx);
    }
    (errors, idx)
}

fn check_sequence_lengths(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    fn recurse(r: &Region, errors: &mut Vec<ErrorObj>, idx: &mut usize) {
        for c in &r.regions {
            recurse(c, errors, idx);
        }
        if !r.sequence.is_empty() {
            let l = r.sequence.chars().count() as i64;
            if !(r.min_len..=r.max_len).contains(&l) {
                push_error(
                    errors,
                    idx,
                    "check_sequence_lengths",
                    format!(
                        "'{}' sequence '{}' has length {}, expected range ({}, {})",
                        r.region_id, r.sequence, l, r.min_len, r.max_len
                    ),
                    "region",
                );
            }
        }
    }
    for lib in &spec.library_spec {
        recurse(lib, &mut errors, &mut idx);
    }
    (errors, idx)
}

fn check_read_lengths(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    for read in &spec.sequence_spec {
        if read.max_len < read.min_len {
            push_error(
                &mut errors,
                &mut idx,
                "check_read_lengths",
                format!("Read '{}' max_len is less than min_len", read.read_id),
                "read",
            );
        }
    }
    (errors, idx)
}

fn check_read_file_count(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    let counts: Vec<usize> = spec.sequence_spec.iter().map(|r| r.files.len()).collect();
    let uniq: HashSet<usize> = counts.iter().cloned().collect();
    if uniq.len() != 1 {
        push_error(
            &mut errors,
            &mut idx,
            "check_read_file_count",
            "Reads must have the same number of files".to_string(),
            "read",
        );
    }
    (errors, idx)
}

fn check_region_against_subregion_length(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    fn recurse(r: &Region, errors: &mut Vec<ErrorObj>, idx: &mut usize) {
        if !r.regions.is_empty() {
            let min_sum: i64 = r.regions.iter().map(|s| s.min_len).sum();
            let max_sum: i64 = r.regions.iter().map(|s| s.max_len).sum();
            if r.min_len != min_sum || r.max_len != max_sum {
                push_error(
                    errors,
                    idx,
                    "check_region_against_subregion_length",
                    format!(
                        "Region '{}' min_len/max_len ({}, {}) does not match sum of subregions ({}, {})",
                        r.region_id, r.min_len, r.max_len, min_sum, max_sum
                    ),
                    "region",
                );
            }
            for c in &r.regions {
                recurse(c, errors, idx);
            }
        }
    }
    for lib in &spec.library_spec {
        recurse(lib, &mut errors, &mut idx);
    }
    (errors, idx)
}

fn check_region_against_subregion_sequence(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    fn recurse(r: &Region, errors: &mut Vec<ErrorObj>, idx: &mut usize) {
        if !r.regions.is_empty() {
            let concat: String = r.regions.iter().map(|s| s.sequence.clone()).collect();
            if r.sequence != concat {
                push_error(
                    errors,
                    idx,
                    "check_region_against_subregion_sequence",
                    format!(
                        "Region '{}' sequence '{}' does not match concatenation of subregions '{}'",
                        r.region_id, r.sequence, concat
                    ),
                    "region",
                );
            }
            for c in &r.regions {
                recurse(c, errors, idx);
            }
        }
    }
    for lib in &spec.library_spec {
        recurse(lib, &mut errors, &mut idx);
    }
    (errors, idx)
}

fn check_read_length_against_library(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    for read in &spec.sequence_spec {
        let mode = &read.modality;
        let Some(libspec) = spec.get_libspec(mode) else {
            continue;
        };
        let leaves = libspec.get_leaves_with_region_id(&read.primer_id);
        let pidx = leaves.iter().position(|o| o.region_id == read.primer_id);
        let Some(pidx) = pidx else {
            push_error(
                &mut errors,
                &mut idx,
                "check_read_length_against_library",
                format!(
                    "'{}' primer_id '{}' not found in library leaves for modality '{}'",
                    read.read_id, read.primer_id, mode
                ),
                "read",
            );
            continue;
        };

        let elements: Vec<Region> = if read.strand == "pos" {
            leaves[pidx + 1..].to_vec()
        } else {
            leaves[..pidx].to_vec()
        };

        let sum_max: i128 = elements.iter().map(|o| i128::from(o.max_len)).sum();
        if read.offset != 0
            && (read.offset.checked_add(read.max_len).is_none()
                || i128::from(read.offset) + i128::from(read.max_len) > sum_max)
        {
            push_error(&mut errors, &mut idx, "check_read_length_against_library",
                format!("'{}' offset={} + max_len={} exceeds available sequence (max_sum={}) at primer '{}'",
                    read.read_id, read.offset, read.max_len, sum_max, read.primer_id), "read");
        } else if i128::from(read.max_len) > sum_max {
            let where_str = if read.strand == "pos" {
                "after"
            } else {
                "before"
            };
            push_error(
                &mut errors,
                &mut idx,
                "check_read_length_against_library",
                format!(
                    "'{}' max read length (max_len={}) is greater than sequence-able range (max_sum={}) for library elements {} primer '{}'",
                    read.read_id, read.max_len, sum_max, where_str, read.primer_id
                ),
                "read",
            );
        }
    }
    (errors, idx)
}

fn check_overlapping_read_regions(
    spec: &Assay,
    mut errors: Vec<ErrorObj>,
    mut idx: usize,
) -> (Vec<ErrorObj>, usize) {
    for modality in &spec.modalities {
        let reads = spec.get_seqspec(modality);
        let mut projected_reads = Vec::new();

        for read in reads {
            let Ok((mapped_read, regions)) =
                utils::map_read_id_to_regions(spec, modality, &read.read_id)
            else {
                continue;
            };

            let clipped = if mapped_read.offset == 0 {
                utils::index_read_regions(&mapped_read, regions).unwrap_or_default()
            } else {
                let Ok((exact, uncertain)) = utils::project_read_regions(&mapped_read, regions)
                else {
                    continue; // Length and overflow errors are reported above.
                };
                if !uncertain.is_empty() {
                    push_warning(&mut errors, &mut idx, "check_overlapping_read_regions",
                        format!("read '{}' has indeterminate source slices after its offset; resolve variable region lengths to check all overlaps", mapped_read.read_id), "read");
                }
                exact
            };
            projected_reads.push((mapped_read, clipped));
        }

        for left_idx in 0..projected_reads.len() {
            for right_idx in left_idx + 1..projected_reads.len() {
                let (left, left_regions) = &projected_reads[left_idx];
                let (right, right_regions) = &projected_reads[right_idx];
                let mut shared_region_ids = Vec::new();
                let mut possible = false;
                for region in left_regions {
                    let id = &region.region.region_id;
                    let Some(other) = right_regions.iter().find(|c| c.region.region_id == *id)
                    else {
                        continue;
                    };
                    if left.offset != 0 || right.offset != 0 {
                        match (
                            region.source_interval(&left.strand),
                            other.source_interval(&right.strand),
                        ) {
                            (Some((a, b)), Some((c, d))) if b <= c || d <= a => continue,
                            (Some(_), Some(_)) => (),
                            _ => possible = true,
                        }
                    }
                    if !shared_region_ids.contains(id) {
                        shared_region_ids.push(id.clone());
                    }
                }

                if shared_region_ids.is_empty() {
                    continue;
                }

                let region_list = shared_region_ids
                    .iter()
                    .map(|region_id| format!("'{}'", region_id))
                    .collect::<Vec<_>>()
                    .join(", ");
                push_warning(
                    &mut errors,
                    &mut idx,
                    "check_overlapping_read_regions",
                    format!(
                        "reads '{}' and '{}' in modality '{}' {} region(s) {}. Downstream tools may require explicit overlap handling such as `seqspec index --no-overlap`",
                        left.read_id, right.read_id, modality, if possible { "may overlap in" } else { "both cover" }, region_list
                    ),
                    "read",
                );
            }
        }
    }

    (errors, idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::region_type::RegionTypeValue;
    use crate::utils::load_spec;

    fn dogma_spec() -> Assay {
        fn localize_onlists(region: &mut Region) {
            if let Some(onlist) = region.onlist.as_mut() {
                if matches!(onlist.urltype.as_str(), "http" | "https" | "ftp") {
                    onlist.url = format!("{}.gz", onlist.filename);
                    onlist.urltype = "local".into();
                }
            }
            for child in &mut region.regions {
                localize_onlists(child);
            }
        }

        let mut spec = load_spec(&PathBuf::from("tests/fixtures/spec.yaml"));
        for region in &mut spec.library_spec {
            localize_onlists(region);
        }
        spec
    }

    #[test]
    fn strict_ontology_distinguishes_unregistered_from_unclassified() {
        let mut spec = dogma_spec();
        let parent = &mut spec.library_spec[0];
        parent.region_type = RegionTypeValue::from(UNKNOWN_REGION_TYPE);
        parent.regions[0].region_type = RegionTypeValue::from("RGN:technical:umi");
        let expected = seqspec_check_structural(&spec);
        let strict = seqspec_check_structural_with_ontology(&spec, true);
        assert_eq!(expected[0].severity, "warning");
        assert_eq!(expected[1].severity, "warning");
        assert!(expected[1].error_message.contains("RGN:technical:umi"));
        let mut promoted = expected;
        promoted[1].severity = "error".to_string();
        assert_eq!(strict, promoted);
    }

    #[test]
    fn check_reports_date_pattern_without_embedded_newlines() {
        let mut spec = dogma_spec();
        spec.date = "2016-08-01".into();
        let diagnostics = seqspec_check_without_external(&spec);
        let date = diagnostics
            .iter()
            .find(|d| d.error_object == "date")
            .unwrap();
        assert_eq!(date.error_message.lines().count(), 1);
        assert!(date
            .error_message
            .contains(SCHEMA["properties"]["date"]["pattern"].as_str().unwrap()));
    }

    #[test]
    fn check_onlist_without_object_even_if_library_label_is_wrong() {
        let mut spec = dogma_spec();
        let library = &mut spec.library_spec[0];
        library.region_id = "wrong_label".into();
        let barcode = library
            .regions
            .iter_mut()
            .find(|r| r.onlist.is_some())
            .unwrap();
        let id = barcode.region_id.clone();
        barcode.onlist = None;
        let diagnostics = seqspec_check_structural(&spec);
        assert!(diagnostics
            .iter()
            .any(|d| d.error_type == "check_region_ids_modalities"));
        assert!(diagnostics.iter().any(|d| {
            d.error_type == "check_sequence_types"
                && d.error_message
                    == format!(
                        "'{id}' sequence_type is 'onlist' and does not have an onlist object"
                    )
        }));
    }

    #[test]
    fn check_empty_random_sequence_is_not_an_all_x_sequence() {
        let mut spec = dogma_spec();
        let region = spec.library_spec[0]
            .regions
            .iter_mut()
            .find(|r| r.sequence_type == "random")
            .unwrap();
        region.sequence.clear();
        region.min_len = 0;
        assert!(seqspec_check_structural(&spec).iter().any(|d| {
            d.error_type == "check_sequence_types" && d.error_message.contains("not all X's")
        }));
    }

    #[test]
    fn test_check_valid_spec() {
        let spec = dogma_spec();
        let spec_path = PathBuf::from("tests/fixtures/spec.yaml");
        let diagnostics = seqspec_check(&spec, None, &spec_path);
        // DOGMAseq-DIG is well-formed; only file-existence errors or overlap warnings are expected
        for e in &diagnostics {
            assert!(
                e.error_type == "check_onlist_files_exist"
                    || e.error_type == "check_read_files_exist"
                    || (e.severity == "warning"
                        && e.error_type == "check_overlapping_read_regions"),
                "Unexpected diagnostic type: {} - {}",
                e.error_type,
                e.error_message,
            );
        }
        // No structural/validation error diagnostics
        let structural_errors: Vec<_> = diagnostics
            .iter()
            .filter(|e| {
                e.severity == "error"
                    && e.error_type != "check_onlist_files_exist"
                    && e.error_type != "check_read_files_exist"
            })
            .collect();
        assert!(structural_errors.is_empty());
    }

    #[test]
    fn test_check_validates_region_type_list_shape() {
        let mut spec = dogma_spec();
        let has_region_type_schema_error = |spec: &Assay| {
            let (diagnostics, _) = check_schema(spec, Vec::new(), 0);
            diagnostics.iter().any(|diagnostic| {
                diagnostic.error_type == "check_schema" && diagnostic.error_object == "region_type"
            })
        };

        spec.library_spec[2].regions[1].region_type =
            RegionTypeValue::from(vec!["RGN:partition:cell".to_string()]);
        assert!(!has_region_type_schema_error(&spec));

        spec.library_spec[2].regions[1].region_type = RegionTypeValue::from(Vec::<String>::new());
        assert!(has_region_type_schema_error(&spec));

        spec.library_spec[2].regions[1].region_type =
            RegionTypeValue::from(vec!["barcode".to_string()]);
        assert!(has_region_type_schema_error(&spec));

        spec.library_spec[2].regions[1].region_type = RegionTypeValue::from(vec![
            "RGN:partition:cell".to_string(),
            "RGN:partition:cell".to_string(),
        ]);
        assert!(has_region_type_schema_error(&spec));
    }

    #[test]
    fn test_external_mode_keeps_schema_and_structural_checks() {
        let mut spec = dogma_spec();
        spec.modalities.push(spec.modalities[0].clone());
        spec.library_spec[2].regions[1].region_type = RegionTypeValue::from(Vec::<String>::new());

        let diagnostics = seqspec_check_without_external(&spec);

        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.error_type == "check_schema"));
        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.error_type == "check_unique_modalities"));
        assert!(diagnostics.iter().all(|diagnostic| {
            diagnostic.error_type != "check_onlist_files_exist"
                && diagnostic.error_type != "check_read_files_exist"
        }));
    }

    #[test]
    fn test_check_onlist_files_exist_prefers_local_url() {
        let spec_path = PathBuf::from("tests/fixtures/onlist_read_clip/spec.yaml");
        let mut spec = load_spec(&spec_path);
        let library = spec.get_libspec("rna").unwrap();
        let barcode = library.get_region_by_id("barcode_a").pop().unwrap();
        let expected_url = barcode.onlist.unwrap().url;

        let barcode_region = spec
            .library_spec
            .get_mut(0)
            .unwrap()
            .regions
            .iter_mut()
            .find(|region| region.region_id == "barcode_a")
            .unwrap();
        barcode_region.onlist.as_mut().unwrap().filename = "display.txt".into();

        let diagnostics = seqspec_check(&spec, None, &spec_path);
        assert!(
            diagnostics.iter().all(|diagnostic| {
                diagnostic.error_type != "check_onlist_files_exist"
                    || !diagnostic.error_message.contains(&expected_url)
            }),
            "local onlist existence should resolve through url before filename"
        );
        assert!(
            diagnostics
                .iter()
                .all(|diagnostic| diagnostic.error_type != "check_onlist_files_exist"),
            "changing the display filename should not trigger an onlist existence error"
        );
    }

    #[test]
    fn test_check_onlist_files_exist_errors_when_local_url_is_empty() {
        let spec_path = PathBuf::from("tests/fixtures/onlist_read_clip/spec.yaml");
        let mut spec = load_spec(&spec_path);
        let barcode_region = spec
            .library_spec
            .get_mut(0)
            .unwrap()
            .regions
            .iter_mut()
            .find(|region| region.region_id == "barcode_a")
            .unwrap();
        barcode_region.onlist.as_mut().unwrap().url.clear();

        let diagnostics = seqspec_check(&spec, None, &spec_path);
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.error_type == "check_onlist_files_exist"
                && diagnostic.error_message == "local onlist 'barcode_a.txt' has empty url"
        }));
    }

    #[test]
    fn test_check_read_files_exist_errors_when_local_url_is_empty() {
        let spec_path = PathBuf::from("tests/fixtures/onlist_read_clip/spec.yaml");
        let mut spec = load_spec(&spec_path);
        spec.sequence_spec[0].files[0].url.clear();

        let diagnostics = seqspec_check(&spec, None, &spec_path);
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.error_type == "check_read_files_exist"
                && diagnostic.error_message == "local file 'rna_read.fastq.gz' has empty url"
        }));
    }

    #[test]
    fn test_error_obj_structure() {
        let e = ErrorObj {
            severity: "error".into(),
            error_type: "test_check".into(),
            error_message: "something went wrong".into(),
            error_object: "region".into(),
        };
        assert_eq!(e.severity, "error");
        assert_eq!(e.error_type, "test_check");
        assert_eq!(e.error_message, "something went wrong");
        assert_eq!(e.error_object, "region");
    }

    #[test]
    fn igvf_filter_matches_schema_field_names() {
        let mut spec = load_spec(&PathBuf::from("tests/fixtures/spec.yaml"));
        spec.sequence_spec[0].files[0].md5.clear();
        let errors = seqspec_check_without_external(&spec);
        let is_md5 = |e: &ErrorObj| e.error_type == "check_schema" && e.error_object == "md5";
        assert!(errors.iter().any(is_md5));
        assert!(!filter_errors(errors, "igvf").iter().any(is_md5));
    }

    #[test]
    fn test_filter_errors_igvf() {
        let errors = vec![
            ErrorObj {
                severity: "error".into(),
                error_type: "check_schema".into(),
                error_message: "missing field".into(),
                error_object: "'lib_struct'".into(),
            },
            ErrorObj {
                severity: "error".into(),
                error_type: "check_unique_modalities".into(),
                error_message: "duplicate".into(),
                error_object: "modality".into(),
            },
        ];
        let filtered = filter_errors(errors, "igvf");
        // The check_schema/'lib_struct' error should be filtered out
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].error_type, "check_unique_modalities");
    }

    #[test]
    fn test_filter_errors_unknown_type() {
        let errors = vec![ErrorObj {
            severity: "error".into(),
            error_type: "test".into(),
            error_message: "msg".into(),
            error_object: "obj".into(),
        }];
        let filtered = filter_errors(errors, "unknown_filter");
        assert_eq!(filtered.len(), 1); // no filtering applied
    }

    #[test]
    fn test_filter_errors_igvf_onlist_skip() {
        let errors = vec![
            ErrorObj {
                severity: "error".into(),
                error_type: "check_schema".into(),
                error_message: "missing field".into(),
                error_object: "'lib_struct'".into(),
            },
            ErrorObj {
                severity: "error".into(),
                error_type: "check_onlist_files_exist".into(),
                error_message: "file missing".into(),
                error_object: "onlist".into(),
            },
            ErrorObj {
                severity: "error".into(),
                error_type: "check_unique_modalities".into(),
                error_message: "duplicate".into(),
                error_object: "modality".into(),
            },
        ];
        let filtered = filter_errors(errors, "igvf_onlist_skip");
        // Both check_schema/'lib_struct' and check_onlist_files_exist/onlist should be filtered
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].error_type, "check_unique_modalities");
    }

    #[test]
    fn test_check_with_igvf_filter() {
        let spec = dogma_spec();
        let spec_path = PathBuf::from("tests/fixtures/spec.yaml");
        let unfiltered = seqspec_check(&spec, None, &spec_path);
        let filtered = seqspec_check(&spec, Some("igvf"), &spec_path);
        assert!(filtered.len() <= unfiltered.len());
    }

    #[test]
    fn test_check_invalid_spec_duplicate_modalities() {
        use crate::models::region::Region;
        let spec = Assay::new(
            "test".into(),
            "test".into(),
            "".into(),
            "".into(),
            "".into(),
            vec!["rna".into(), "rna".into()], // duplicate
            "".into(),
            vec![],
            vec![
                Region::new(
                    "rna".into(),
                    "rna".into(),
                    "rna".into(),
                    "joined".into(),
                    "".into(),
                    0,
                    0,
                    None,
                    vec![],
                ),
                Region::new(
                    "rna".into(),
                    "rna".into(),
                    "rna".into(),
                    "joined".into(),
                    "".into(),
                    0,
                    0,
                    None,
                    vec![],
                ),
            ],
            None,
            None,
            None,
            None,
            None,
        );
        let spec_path = PathBuf::from("tests/fixtures/spec.yaml");
        let errors = seqspec_check(&spec, None, &spec_path);
        let has_dup = errors
            .iter()
            .any(|e| e.error_type == "check_unique_modalities");
        assert!(has_dup, "Should detect duplicate modalities");
    }

    #[test]
    fn test_check_sequence_types_flags_random_region_with_n_sequence() {
        let spec_path = PathBuf::from("tests/fixtures/random_with_n/spec.yaml");
        let spec = load_spec(&spec_path);
        let errors = seqspec_check(&spec, None, &spec_path);

        assert!(errors.iter().any(|error| {
            error.error_type == "check_sequence_types"
                && error
                    .error_message
                    .contains("'index7' sequence_type is 'random' and sequence is not all X's")
        }));
    }

    #[test]
    fn test_check_warns_on_overlapping_read_regions() {
        let spec_path = PathBuf::from("tests/fixtures/check_overlap_warning/spec.yaml");
        let spec = load_spec(&spec_path);
        let diagnostics = seqspec_check(&spec, None, &spec_path);

        let errors: Vec<_> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == "error")
            .collect();
        let warnings: Vec<_> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == "warning")
            .collect();

        assert!(errors.is_empty());
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].error_type, "check_overlapping_read_regions");
        assert!(warnings[0]
            .error_message
            .contains("seqspec index --no-overlap"));
        assert!(warnings[0].error_message.contains("'barcode'"));
        assert!(warnings[0].error_message.contains("'umi'"));
    }

    #[test]
    fn test_check_warns_only_for_non_scannable_primer_region() {
        let spec_path = PathBuf::from("tests/fixtures/check_primer_warning/spec.yaml");
        let spec = load_spec(&spec_path);
        let diagnostics = seqspec_check_without_external(&spec);

        let primer_warnings = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.error_type == "check_primer_regions")
            .collect::<Vec<_>>();

        assert_eq!(primer_warnings.len(), 1);
        assert_eq!(primer_warnings[0].severity, "warning");
        assert!(primer_warnings[0].error_message.contains("bad_R1"));
        assert!(primer_warnings[0].error_message.contains("bad_primer"));
    }

    #[test]
    fn test_check_validates_primer_anchors_across_the_region_tree() {
        let spec_path = PathBuf::from("tests/fixtures/check_primer_warning/spec.yaml");
        let mut spec = load_spec(&spec_path);
        spec.sequence_spec[0].primer_id = "rna".to_string();

        let diagnostics = seqspec_check_without_external(&spec);
        let primer_warnings = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.error_type == "check_primer_regions")
            .collect::<Vec<_>>();

        assert!(primer_warnings.iter().any(|diagnostic| {
            diagnostic.error_message.contains("fixed_R1")
                && diagnostic.error_message.contains("'rna'")
        }));
    }
}

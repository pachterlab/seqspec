use crate::auth::RemoteAccess;
use crate::models::assay::Assay;
use crate::models::onlist::Onlist;
use crate::onlist_io;
use crate::region::Region;
use crate::seqspec_find::{find_locations, FindLocations};
use crate::utils;
use clap::Args;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Args)]
pub struct OnlistArgs {
    #[clap(
        short,
        long,
        help = "Path to output file (required for download/join operations)",
        value_name = "OUT"
    )]
    output: Option<PathBuf>,

    #[clap(short, long, help = "Selector", value_parser = ["read", "region", "region-type"], default_value = "read")]
    selector: String,

    #[clap(short, long, help = "Format for combining multiple onlists", value_parser = ["product", "multi"], default_value = None)]
    format: Option<String>,

    #[clap(short = 'i', long, help = "ID to search for")]
    id: Option<String>,

    #[clap(short, long, help = "Modality", required = true)]
    modality: String,

    #[clap(long, env = "SEQSPEC_AUTH_PROFILE", value_name = "PROFILE")]
    auth_profile: Option<String>,

    #[clap(help = "Sequencing specification yaml file", required = true)]
    yaml: PathBuf,
}

pub fn run_onlist(args: &OnlistArgs) {
    validate_onlist_args(args);
    let source = std::path::absolute(&args.yaml).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });
    let base_path = source.parent().unwrap_or(Path::new("."));
    let spec = utils::load_spec_path(&args.yaml).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });
    let remote_access = RemoteAccess::load(args.auth_profile.as_deref()).unwrap_or_else(|err| {
        eprintln!("{}", err);
        std::process::exit(1);
    });

    let onlists = get_onlists(&spec, &args.modality, &args.selector, args.id.as_deref())
        .unwrap_or_else(|err| {
            eprintln!("{}", err);
            std::process::exit(1);
        });
    if onlists.is_empty() {
        println!("No onlists found");
        return;
    }

    if let Some(fmt) = &args.format {
        let save_path = args.output.clone().unwrap_or(base_path.join("joined.txt"));
        let result_path =
            join_onlists_and_save(&onlists, fmt, &save_path, base_path, &remote_access)
                .unwrap_or_else(|err| {
                    eprintln!("{err}");
                    std::process::exit(1);
                });
        println!("{}", result_path.display());
    } else {
        let urls =
            download_onlists_to_path(&onlists, args.output.as_deref(), base_path, &remote_access)
                .unwrap_or_else(|err| {
                    eprintln!("{err}");
                    std::process::exit(1);
                });
        for url in urls {
            println!("{url}");
        }
    }
}

fn validate_onlist_args(args: &OnlistArgs) {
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

#[derive(Debug)]
pub(crate) enum OnlistError {
    Value(String),
    Index(String, Vec<String>),
}

impl std::fmt::Display for OnlistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Value(msg) => f.write_str(msg),
            Self::Index(msg, ids) if ids.is_empty() => write!(f, "{msg} []"),
            Self::Index(msg, ids) => write!(f, "{msg} ['{}']", ids.join("', '")),
        }
    }
}

fn get_onlists<'a>(
    spec: &'a Assay,
    modality: &str,
    selector: &str,
    id: Option<&str>,
) -> Result<Vec<(&'a Region, &'a Onlist)>, OnlistError> {
    Ok(onlist_paths(spec, modality, selector, id)?
        .into_iter()
        .filter_map(|path| {
            let region = spec.region_at(&path);
            region.onlist.as_ref().map(|list| (region, list))
        })
        .collect())
}

/// Return paths, not file IDs: multiple regions may refer to the same onlist.
pub(crate) fn onlist_paths(
    spec: &Assay,
    modality: &str,
    selector: &str,
    id: Option<&str>,
) -> Result<Vec<Vec<usize>>, OnlistError> {
    let query = id.unwrap_or("None");
    match selector {
        "read" => {
            use utils::ReadMappingError;
            let (read, mut paths) =
                utils::read_region_paths(spec, modality, id).map_err(|err| match err {
                    ReadMappingError::Read => OnlistError::Index(
                        format!("read_id {query} not found in reads"),
                        spec.sequence_spec
                            .iter()
                            .map(|r| r.read_id.clone())
                            .collect(),
                    ),
                    ReadMappingError::Primer(primer, ids) => {
                        OnlistError::Index(format!("primer_id {primer} not found in regions"), ids)
                    }
                    ReadMappingError::Modality(msg) => OnlistError::Value(msg),
                })?;
            if read.offset != 0 {
                let regions = paths.iter().map(|p| spec.region_at(p).clone()).collect();
                let projected =
                    utils::index_read_regions(read, regions).map_err(OnlistError::Value)?;
                paths.retain(|p| {
                    let region = spec.region_at(p);
                    region.onlist.is_some()
                        && projected
                            .iter()
                            .any(|c| c.region.region_id == region.region_id)
                });
                return Ok(paths);
            }
            // The read selector clips to [0, max_len). Count every region,
            // including those without an onlist, when advancing the offset.
            let mut stop = 0i128;
            paths.retain(|path| {
                let region = spec.region_at(path);
                let start = stop;
                stop += i128::from(region.max_len);
                start < i128::from(read.max_len) && stop > 0 && region.onlist.is_some()
            });
            return Ok(paths);
        }
        "region-type" => {
            // For a unique read, preserve its strand order across the whole
            // library. This selector is not clipped to the read window.
            let mut hits = Vec::new();
            let mut names = Vec::new();
            for read in spec.sequence_spec.iter().filter(|r| r.modality == modality) {
                let Ok((_, paths)) = utils::read_region_paths(spec, modality, Some(&read.read_id))
                else {
                    continue;
                };
                let before = hits.len();
                hits.extend(paths.into_iter().filter(|path| {
                    let region = spec.region_at(path);
                    region.onlist.is_some() && region.region_type.matches(query)
                }));
                if hits.len() > before {
                    names.push(read.read_id.as_str());
                }
            }
            match names.len() {
                0 => {} // Fall back to library order when no read covers the type.
                1 => return Ok(hits),
                _ => return Err(OnlistError::Value(format!(
                    "region-type '{query}' matches regions in multiple reads for modality '{modality}': {}. Use -s read or -s region to disambiguate.",
                    names.join(", ")
                ))),
            }
        }
        "region" => {}
        _ => return Err(OnlistError::Value(format!("Unknown selector: {selector}"))),
    }

    let FindLocations::Regions(mut paths) =
        find_locations(spec, selector, modality, id).map_err(OnlistError::Value)?
    else {
        unreachable!("only region selectors reach the library lookup");
    };
    paths.retain(|path| spec.region_at(path).onlist.is_some());
    if paths.is_empty() && selector == "region" {
        return Err(OnlistError::Value(format!(
            "No onlist found for region {query}"
        )));
    }
    Ok(paths)
}

/// A local onlist is never copied. Without an output path, remote URLs
/// are also returned as-is and no network access is needed.
pub(crate) fn onlist_url(
    ol: &Onlist,
    base_path: &Path,
    output: Option<&Path>,
) -> Result<String, String> {
    if ol.urltype == "local" {
        return Ok(utils::full_path(
            Some(base_path),
            utils::local_onlist_locator(ol)?,
        ));
    }
    let Some(out) = output else {
        return Ok(ol.url.clone());
    };
    let name = out.file_name().unwrap_or_default().to_string_lossy();
    Ok(utils::full_path(
        out.parent(),
        &format!("{}_{name}", ol.file_id),
    ))
}

fn read_remote(
    region: &Region,
    ol: &Onlist,
    remote_access: &RemoteAccess,
) -> Result<Vec<String>, String> {
    let url = if ol.url.is_empty() {
        &ol.filename
    } else {
        &ol.url
    };
    remote_access
        .with_reader(url, |reader| onlist_io::read(reader, region))
        .map(|loaded| loaded.entries)
        .map_err(|err| format!("Could not read onlist '{}': {err}", ol.filename))
}

fn download_onlists_to_path(
    onlists: &[(&Region, &Onlist)],
    output_path: Option<&Path>,
    base_path: &Path,
    remote_access: &RemoteAccess,
) -> Result<Vec<String>, String> {
    onlists
        .iter()
        .map(|(region, ol)| {
            let url = onlist_url(ol, base_path, output_path)?;
            if output_path.is_some() && ol.urltype != "local" {
                let content = read_remote(region, ol, remote_access)?;
                write_onlist(content, Path::new(&url))?;
            }
            Ok(url)
        })
        .collect()
}

fn join_onlists_and_save(
    onlists: &[(&Region, &Onlist)],
    format_type: &str,
    output_path: &Path,
    base_path: &Path,
    remote_access: &RemoteAccess,
) -> Result<PathBuf, String> {
    let mut contents = Vec::with_capacity(onlists.len());
    for (region, ol) in onlists {
        let content = if ol.urltype == "local" {
            let path = onlist_io::local_path(ol, Some(base_path)).map_err(|e| e.to_string())?;
            onlist_io::load(&path, region)
                .map_err(|e| format!("{}: {e:#}", path.display()))?
                .entries
        } else {
            read_remote(region, ol, remote_access)?
        };
        contents.push(content);
    }
    // Finish reading every input before opening a possibly existing output.
    write_onlist(OnlistRows::new(contents, format_type)?, output_path)?;
    Ok(output_path.to_owned())
}

fn write_onlist(rows: impl IntoIterator<Item = String>, path: &Path) -> Result<(), String> {
    write_rows(rows, path)
        .map_err(|err| format!("Could not write onlist '{}': {err}", path.display()))
}

pub(crate) fn write_rows(
    rows: impl IntoIterator<Item = String>,
    path: &Path,
) -> std::io::Result<()> {
    let mut output = BufWriter::new(fs::File::create(path)?);
    for line in rows {
        writeln!(output, "{line}")?;
    }
    output.flush()
}

/// Keep just the input pools and the current row. Advancing the rightmost
/// column first matches itertools.product, including a single empty product.
pub(crate) struct Product<T> {
    columns: Vec<Vec<T>>,
    indices: Vec<usize>,
    done: bool,
}

impl<T> Product<T> {
    pub(crate) fn new(columns: Vec<Vec<T>>) -> Self {
        Self {
            indices: vec![0; columns.len()],
            done: columns.iter().any(Vec::is_empty),
            columns,
        }
    }

    pub(crate) fn next_row(&mut self) -> Option<Vec<&T>> {
        if self.done {
            return None;
        }
        let row = self
            .columns
            .iter()
            .zip(&self.indices)
            .map(|(col, &i)| &col[i])
            .collect();
        for (col, i) in self.columns.iter().zip(&mut self.indices).rev() {
            *i += 1;
            if *i < col.len() {
                return Some(row);
            }
            *i = 0;
        }
        self.done = true;
        Some(row)
    }
}

/// None denotes an exhausted column, not an empty string.
pub(crate) fn multi_row(cells: impl Iterator<Item = Option<String>>) -> Option<String> {
    let mut row = String::new();
    let mut any = false;
    for (i, cell) in cells.enumerate() {
        if i != 0 {
            row.push(' ');
        }
        any |= cell.is_some();
        row.push_str(cell.as_deref().unwrap_or("-"));
    }
    any.then_some(row)
}

pub(crate) enum OnlistRows {
    Product(Product<String>),
    Multi(Vec<std::vec::IntoIter<String>>),
}

impl OnlistRows {
    pub(crate) fn new(columns: Vec<Vec<String>>, format: &str) -> Result<Self, String> {
        match format {
            "product" => Ok(Self::Product(Product::new(columns))),
            "multi" => Ok(Self::Multi(
                columns.into_iter().map(Vec::into_iter).collect(),
            )),
            _ => Err(format!("Unknown format type: {format}")),
        }
    }
}

impl Iterator for OnlistRows {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        match self {
            Self::Product(rows) => Some(rows.next_row()?.into_iter().map(String::as_str).collect()),
            Self::Multi(columns) => multi_row(columns.iter_mut().map(Iterator::next)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_test_dir(prefix: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "{}-{}-{}",
            prefix,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn test_large_product_yields_only_requested_rows() {
        let columns = vec![vec!["a".into(), "b".into()]; 64];
        let mut rows = OnlistRows::new(columns, "product").unwrap();
        assert_eq!(rows.next().unwrap(), "a".repeat(64));
        assert_eq!(rows.next().unwrap(), format!("{}b", "a".repeat(63)));
    }

    #[test]
    fn test_join_product() {
        let lists = vec![vec!["A".into(), "B".into()], vec!["1".into(), "2".into()]];
        let result: Vec<_> = OnlistRows::new(lists, "product").unwrap().collect();
        assert_eq!(result.len(), 4);
        assert!(result.contains(&"A1".to_string()));
        assert!(result.contains(&"A2".to_string()));
        assert!(result.contains(&"B1".to_string()));
        assert!(result.contains(&"B2".to_string()));
    }

    #[test]
    fn test_join_product_three_lists() {
        let lists = vec![
            vec!["A".into(), "B".into()],
            vec!["1".into()],
            vec!["x".into(), "y".into()],
        ];
        let result: Vec<_> = OnlistRows::new(lists, "product").unwrap().collect();
        assert_eq!(result.len(), 4); // 2 * 1 * 2
        assert!(result.contains(&"A1x".to_string()));
        assert!(result.contains(&"B1y".to_string()));
    }

    #[test]
    fn test_join_product_empty() {
        let lists: Vec<Vec<String>> = vec![];
        let result: Vec<_> = OnlistRows::new(lists, "product").unwrap().collect();
        assert_eq!(result, [""]);
        assert_eq!(
            OnlistRows::new(vec![vec![]], "product").unwrap().next(),
            None
        );
    }

    #[test]
    fn test_join_multi() {
        let lists = vec![
            vec!["A".into(), "B".into(), "C".into()],
            vec!["1".into(), "2".into()],
        ];
        let result: Vec<_> = OnlistRows::new(lists, "multi").unwrap().collect();
        assert_eq!(result.len(), 3); // max length
        assert_eq!(result[0], "A 1");
        assert_eq!(result[1], "B 2");
        assert_eq!(result[2], "C -"); // padded with "-"
    }

    #[test]
    fn test_join_multi_empty() {
        let lists: Vec<Vec<String>> = vec![];
        let result: Vec<_> = OnlistRows::new(lists, "multi").unwrap().collect();
        assert!(result.is_empty());
    }

    #[test]
    fn test_join_onlist_contents_dispatches() {
        let lists = vec![vec!["A".into(), "B".into()], vec!["1".into(), "2".into()]];
        let product: Vec<_> = OnlistRows::new(lists.clone(), "product").unwrap().collect();
        assert_eq!(product, ["A1", "A2", "B1", "B2"]);
        let multi: Vec<_> = OnlistRows::new(lists, "multi").unwrap().collect();
        assert_eq!(multi, ["A 1", "B 2"]);
        assert!(OnlistRows::new(vec![], "invalid").is_err());
    }

    #[test]
    fn test_get_onlists_by_region_type_errors_when_matches_span_reads() {
        let spec = crate::utils::load_spec(&std::path::PathBuf::from("tests/fixtures/spec.yaml"));
        let err = get_onlists(&spec, "rna", "region-type", Some("barcode"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches regions in multiple reads"));
        assert!(err.contains("rna_R1"));
        assert!(err.contains("rna_R2"));
    }

    #[test]
    fn test_get_onlists_by_region() {
        let spec = crate::utils::load_spec(&std::path::PathBuf::from("tests/fixtures/spec.yaml"));
        let onlists = get_onlists(&spec, "rna", "region", Some("rna_cell_bc")).unwrap();
        assert_eq!(onlists.len(), 1);
        assert_eq!(onlists[0].1.filename, "RNA-737K-arc-v1.txt");
    }

    #[test]
    fn test_get_onlists_by_read() {
        let spec = crate::utils::load_spec(&std::path::PathBuf::from("tests/fixtures/spec.yaml"));
        let rna_reads = spec.get_seqspec("rna");
        assert_eq!(rna_reads.len(), 2);
        // rna_R1 maps to regions including rna_cell_bc which has an onlist
        let onlists = get_onlists(&spec, "rna", "read", Some(&rna_reads[0].read_id)).unwrap();
        assert_eq!(onlists.len(), 1);
        assert_eq!(onlists[0].1.filename, "RNA-737K-arc-v1.txt");
    }

    #[test]
    fn test_get_onlists_by_read_respects_read_window() {
        let spec = crate::utils::load_spec(&std::path::PathBuf::from(
            "tests/fixtures/onlist_read_clip/spec.yaml",
        ));
        let onlists = get_onlists(&spec, "rna", "read", Some("rna_read")).unwrap();
        let file_ids = onlists
            .iter()
            .map(|(_, onlist)| onlist.file_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(file_ids, vec!["barcode_a.txt"]);
    }

    #[test]
    fn test_get_onlists_empty_modality() {
        let spec = crate::utils::load_spec(&std::path::PathBuf::from("tests/fixtures/spec.yaml"));
        let onlists = get_onlists(&spec, "rna", "region-type", Some("nonexistent_type")).unwrap();
        assert!(onlists.is_empty());
    }

    #[test]
    fn test_get_onlists_region_type_uses_read_order_when_unique() {
        let spec = crate::utils::load_spec(&std::path::PathBuf::from(
            "tests/fixtures/onlist_issue_68/spec.yaml",
        ));
        let onlists = get_onlists(&spec, "rna", "region-type", Some("barcode")).unwrap();
        let file_ids = onlists
            .iter()
            .map(|(_, onlist)| onlist.file_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(file_ids, vec!["barcode_b.txt", "barcode_a.txt"]);
    }

    #[test]
    fn test_get_onlists_region_type_errors_when_matches_span_multiple_reads() {
        let spec = crate::utils::load_spec(&std::path::PathBuf::from(
            "tests/fixtures/onlist_ambiguous_region_type/spec.yaml",
        ));
        let err = get_onlists(&spec, "rna", "region-type", Some("barcode"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches regions in multiple reads"));
        assert!(err.contains("rna_read_1"));
        assert!(err.contains("rna_read_2"));
    }

    #[test]
    fn test_get_onlist_urls_prefers_local_url() {
        let base = PathBuf::from("/tmp/spec-root");
        let onlist = Onlist::new(
            "ol1".into(),
            "display.txt".into(),
            "txt".into(),
            0,
            "nested/whitelist.txt".into(),
            "local".into(),
            String::new(),
        );

        let url = onlist_url(&onlist, &base, None).unwrap();
        assert_eq!(url, "/tmp/spec-root/nested/whitelist.txt");
    }

    #[test]
    fn test_join_onlists_and_save_reads_local_onlists_from_url() {
        let root = unique_test_dir("seqspec-onlist");
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("whitelist.txt"), "AAAA\nCCCC\n").unwrap();

        let ol = Onlist::new(
            "ol1".into(),
            "display.txt".into(),
            "txt".into(),
            0,
            "nested/whitelist.txt".into(),
            "local".into(),
            String::new(),
        );
        let region = Region::new(
            "barcode".into(),
            "barcode".into(),
            "barcode".into(),
            "onlist".into(),
            "NNNN".into(),
            4,
            4,
            Some(ol),
            vec![],
        );
        let onlists = [(&region, region.onlist.as_ref().unwrap())];
        let output = root.join("joined.txt");
        let remote_access = RemoteAccess::anonymous();

        let result_path =
            join_onlists_and_save(&onlists, "product", &output, &root, &remote_access).unwrap();

        assert_eq!(result_path, output);
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "AAAA\nCCCC\n");

        std::fs::remove_dir_all(root).unwrap();
    }
}

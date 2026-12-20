use crate::auth::RemoteAccess;
use crate::compat::AssayCompat;
use crate::models::assay::Assay;
use crate::models::onlist::Onlist;
use crate::models::read::Read;
use crate::models::region::{Region, RegionCoordinate};

use anyhow::{Context, Result};
use flate2::read::MultiGzDecoder;
use serde_yaml;
use serde_yaml::Value;
use std::io::{Cursor, Read as IoRead};
use std::path::{Component, Path, PathBuf};

pub fn complement_base(c: char) -> char {
    match c {
        'A' => 'T',
        'T' => 'A',
        'G' => 'C',
        'C' => 'G',
        'R' => 'Y',
        'Y' => 'R',
        'S' => 'S',
        'W' => 'W',
        'K' => 'M',
        'M' => 'K',
        'B' => 'V',
        'D' => 'H',
        'V' => 'B',
        'H' => 'D',
        'N' => 'N',
        'X' => 'X',
        _ => 'N',
    }
}

pub fn complement_seq(s: &str) -> String {
    s.chars()
        .map(|c| complement_base(c.to_ascii_uppercase()))
        .collect()
}

// pub fn to_pydict<T: serde::Serialize>(py: Python<'_>, v: &T) -> Result<PyObject, serde_json::Error> {
//     let obj = pythonize::pythonize(py, v)?;
//     Ok(obj.into())
// }

/// Four-space indentation and ASCII escapes, as in the Python CLI.
pub(crate) fn pretty_json(value: &(impl serde::Serialize + ?Sized)) -> serde_json::Result<String> {
    let mut buf = Vec::new();
    let indent = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    value.serialize(&mut serde_json::Serializer::with_formatter(
        &mut buf, indent,
    ))?;
    let json = String::from_utf8(buf).map_err(serde::ser::Error::custom)?;
    // Match json.dumps(..., indent=4), including ASCII escapes for Unicode names.
    if json.is_ascii() && !json.contains('\x7f') {
        return Ok(json);
    }
    let mut escaped = String::with_capacity(json.len());
    for unit in json.encode_utf16() {
        if unit < 127 {
            escaped.push(unit as u8 as char);
        } else {
            use std::fmt::Write;
            write!(escaped, "\\u{unit:04x}").unwrap();
        }
    }
    Ok(escaped)
}

pub fn is_remote_source(source: &str) -> bool {
    matches!(
        source.split_once("://").map(|(scheme, _)| scheme),
        Some("http" | "https" | "ftp")
    )
}

pub fn local_source_path(source: &str) -> Option<PathBuf> {
    if is_remote_source(source) {
        None
    } else {
        Some(PathBuf::from(source))
    }
}

pub fn spec_base_from_source(source: &str) -> Option<PathBuf> {
    local_source_path(source).and_then(|path| path.parent().map(|parent| parent.to_path_buf()))
}

pub fn load_spec(spec: &Path) -> Assay {
    load_spec_path(spec).expect("Could not read values.")
}

pub fn load_spec_path(spec: &Path) -> Result<Assay> {
    let mut f = std::fs::File::open(spec)
        .with_context(|| format!("Could not open file '{}'.", spec.display()))?;
    let mut magic = [0_u8; 2];
    f.read_exact(&mut magic)
        .with_context(|| format!("Could not read file header for '{}'.", spec.display()))?;
    drop(f);

    let reader: Box<dyn IoRead> = if magic == [0x1f, 0x8b] {
        let gz = MultiGzDecoder::new(
            std::fs::File::open(spec)
                .with_context(|| format!("Could not open file '{}'.", spec.display()))?,
        );
        Box::new(gz)
    } else {
        Box::new(
            std::fs::File::open(spec)
                .with_context(|| format!("Could not open file '{}'.", spec.display()))?,
        )
    };

    load_spec_reader(reader)
}

fn document_reader(bytes: &[u8]) -> Box<dyn IoRead + '_> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        Box::new(MultiGzDecoder::new(Cursor::new(bytes)))
    } else {
        Box::new(Cursor::new(bytes))
    }
}

pub fn load_spec_bytes(bytes: &[u8]) -> Result<Assay> {
    load_spec_reader(document_reader(bytes))
}

/// Inspect metadata without interpreting a possibly newer read model.
#[derive(serde::Deserialize)]
pub struct SpecHeader {
    pub seqspec_version: Option<String>,
    #[serde(default)]
    pub assay_id: String,
}

pub fn spec_header(bytes: &[u8]) -> Result<SpecHeader> {
    let raw = serde_yaml::from_reader(document_reader(bytes))?;
    Ok(serde_yaml::from_value(strip_yaml_tags(raw))?)
}

pub(crate) fn file_version(source: &str, remote_access: &RemoteAccess) -> Result<String> {
    let bytes = if is_remote_source(source) {
        remote_access.with_reader(source, |mut reader| {
            let mut data = Vec::new();
            reader.read_to_end(&mut data)?;
            Ok(data)
        })?
    } else {
        std::fs::read(source)?
    };
    Ok(spec_header(&bytes)?.seqspec_version.unwrap_or_default())
}

pub fn load_spec_reader<R: IoRead>(reader: R) -> Result<Assay> {
    let raw: Value = serde_yaml::from_reader(reader).context("Could not read values.")?;
    let spec: AssayCompat = serde_yaml::from_value(strip_yaml_tags(raw))
        .map_err(|err| anyhow::anyhow!("Could not read values: {err}"))?;

    let spec = spec.into_assay();
    spec.validate_read_version().map_err(anyhow::Error::msg)?;
    Ok(spec)
}

pub fn load_spec_source(source: &str, remote_access: &RemoteAccess) -> Result<Assay> {
    if is_remote_source(source) {
        remote_access.with_reader(source, |mut reader| {
            let mut data = Vec::new();
            reader.read_to_end(&mut data)?;
            load_spec_bytes(&data)
        })
    } else {
        load_spec_path(Path::new(source))
    }
}

pub fn validate_source_exists(source: &str, remote_access: &RemoteAccess) -> Result<()> {
    if is_remote_source(source) {
        remote_access
            .with_reader(source, |mut reader| {
                let mut data = Vec::new();
                reader.read_to_end(&mut data)?;
                Ok(())
            })
            .map_err(|_| anyhow::anyhow!("Input source does not exist: {}", source))
    } else if Path::new(source).exists() {
        Ok(())
    } else {
        Err(anyhow::anyhow!("Input source does not exist: {}", source))
    }
}

fn strip_yaml_tags(value: Value) -> Value {
    match value {
        Value::Tagged(tagged) => strip_yaml_tags(tagged.value),
        Value::Sequence(sequence) => {
            Value::Sequence(sequence.into_iter().map(strip_yaml_tags).collect())
        }
        Value::Mapping(mapping) => {
            let mut normalized = serde_yaml::Mapping::new();
            for (key, value) in mapping {
                normalized.insert(strip_yaml_tags(key), strip_yaml_tags(value));
            }
            Value::Mapping(normalized)
        }
        other => other,
    }
}

pub(crate) fn full_path(spec_base: Option<&Path>, url: &str) -> String {
    let Some(base) = spec_base else {
        return url.to_owned();
    };
    // Like pathlib, collapse repeated separators and "." but preserve "..".
    let joined = base.join(url);
    let path: PathBuf = joined
        .components()
        .filter(|c| *c != Component::CurDir)
        .collect();
    #[cfg(unix)]
    {
        // POSIX pathlib preserves exactly two leading slashes.
        let raw = joined.as_os_str().as_encoded_bytes();
        if raw.starts_with(b"//") && !raw.starts_with(b"///") {
            return format!("/{}", path.display());
        }
    }
    if path.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        path.to_string_lossy().into_owned()
    }
}

pub fn local_resource_url<'a>(
    url: &'a str,
    filename: &str,
    resource: &str,
) -> Result<&'a str, String> {
    if url.is_empty() {
        Err(format!("local {} '{}' has empty url", resource, filename))
    } else {
        Ok(url)
    }
}

pub fn local_onlist_locator(onlist: &Onlist) -> Result<&str, String> {
    local_resource_url(&onlist.url, &onlist.filename, "onlist")
}

// A row may include feature labels after the onlist value.
fn onlist_values(text: &str) -> Vec<String> {
    text.split(['\n', '\r'])
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// Read an onlist, allowing a .gz sibling when the original path is missing.
pub fn read_local_list(path: &std::path::Path) -> Result<Vec<String>, String> {
    let mut p = path.to_path_buf();
    if !path.exists() && !path.as_os_str().as_encoded_bytes().ends_with(b".gz") {
        let mut gz = path.as_os_str().to_owned();
        gz.push(".gz");
        if Path::new(&gz).is_file() {
            p = gz.into();
        }
    }
    if !p.exists() {
        return Err(format!("path not found: {}", path.display()));
    }
    let text = if p.as_os_str().as_encoded_bytes().ends_with(b".gz") {
        let file = std::fs::File::open(p).map_err(|e| e.to_string())?;
        let mut text = String::new();
        MultiGzDecoder::new(file)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        text
    } else {
        std::fs::read_to_string(p).map_err(|e| e.to_string())?
    };
    Ok(onlist_values(&text))
}

/// Fetch a remote text file (http/https/ftp) and return lines
pub fn read_remote_list(url: &str, remote_access: &RemoteAccess) -> Result<Vec<String>, String> {
    let text = remote_access
        .with_reader(url, |mut reader| {
            let mut data = Vec::new();
            reader.read_to_end(&mut data)?;
            let text = if url.ends_with(".gz") {
                let mut dec = MultiGzDecoder::new(&data[..]);
                let mut s = String::new();
                dec.read_to_string(&mut s)?;
                s
            } else {
                String::from_utf8(data)?
            };
            Ok(text)
        })
        .map_err(|e| e.to_string())?;
    Ok(onlist_values(&text))
}

/// Map a read_id to the ordered list of regions on that read's strand.
///
/// Behavior mirrors Python utils.map_read_id_to_regions:
/// - Find the `Read` by `read_id` and its `primer_id`.
/// - From the library spec for `modality`, collect an ordered list where the
///   primer region is present (but not its children).
/// - If strand is "neg", return all regions before the primer in reverse order.
///   Else, return all regions after the primer in forward order.
pub fn map_read_id_to_regions(
    spec: &Assay,
    modality: &str,
    read_id: &str,
) -> Result<(Read, Vec<Region>), String> {
    try_map_read_id_to_regions(spec, modality, read_id)
        .map_err(|err| err.message(modality, read_id))
}

pub(crate) fn try_map_read_id_to_regions(
    spec: &Assay,
    modality: &str,
    read_id: &str,
) -> Result<(Read, Vec<Region>), ReadMappingError> {
    let (read, paths) = read_region_paths(spec, modality, Some(read_id))?;
    let regions = paths
        .into_iter()
        .map(|path| spec.region_at(&path).clone())
        .collect();
    Ok((read.clone(), regions))
}

#[derive(Debug)]
pub(crate) enum ReadMappingError {
    Read,
    Modality(String),
    Primer(String, Vec<String>),
}

impl ReadMappingError {
    pub(crate) fn message(&self, modality: &str, read_id: &str) -> String {
        match self {
            Self::Read => format!("read_id '{read_id}' not found"),
            Self::Modality(_) => format!("modality '{modality}' not found in library_spec"),
            Self::Primer(id, ids) => format!("primer_id '{id}' not found in regions {ids:?}"),
        }
    }
}

/// Keep paths until the caller decides whether it wants copies or the original objects.
pub(crate) fn read_region_paths<'a>(
    spec: &'a Assay,
    modality: &str,
    read_id: Option<&str>,
) -> Result<(&'a Read, Vec<Vec<usize>>), ReadMappingError> {
    let read = spec
        .sequence_spec
        .iter()
        .find(|read| Some(read.read_id.as_str()) == read_id)
        .ok_or(ReadMappingError::Read)?;
    let root = spec
        .library_index(modality)
        .map_err(ReadMappingError::Modality)?;
    let mut leaves = Vec::new();
    let mut primer = None;
    spec.library_spec[root].visit_leaves_with_region_id(
        &read.primer_id,
        &mut vec![root],
        &mut |region, path| {
            if primer.is_none() && region.region_id == read.primer_id {
                primer = Some(leaves.len());
            }
            leaves.push(path.to_vec());
        },
    );
    let index = primer.ok_or_else(|| {
        ReadMappingError::Primer(
            read.primer_id.clone(),
            leaves
                .iter()
                .map(|p| spec.region_at(p).region_id.clone())
                .collect(),
        )
    })?;
    if read.strand == "neg" {
        leaves.truncate(index);
        leaves.reverse();
    } else {
        leaves.drain(..=index);
    }
    Ok((read, leaves))
}

/// A region whose observed bases cannot be inferred from the declared lengths.
#[derive(Clone, Debug, serde::Serialize, PartialEq, Eq)]
pub struct IndeterminateRegion {
    pub region_id: String,
    pub start_min: i64,
    pub start_max: i64,
    pub stop_min: i64,
    pub stop_max: i64,
}

/// Project strand-ordered regions into FASTQ coordinates. Never shorten the
/// source region: a clipped fixed sequence or onlist needs its original span.
pub fn project_read_regions(
    read: &Read,
    regions: Vec<Region>,
) -> Result<(Vec<RegionCoordinate>, Vec<IndeterminateRegion>), String> {
    let overflow = || format!("read '{}' coordinate overflow", read.read_id);
    if read.offset < 0 || read.max_len < 0 {
        return Err(format!(
            "invalid read length or offset for '{}'",
            read.read_id
        ));
    }
    let end = read.offset.checked_add(read.max_len).ok_or_else(overflow)?;
    let local = |x: i64| (x - read.offset).clamp(0, read.max_len);
    let (mut lo, mut hi) = (0_i64, 0_i64);
    let mut exact = Vec::new();
    let mut uncertain = Vec::new();
    for region in regions {
        if lo >= end {
            break;
        }
        if region.min_len < 0 || region.max_len < region.min_len {
            return Err(format!("invalid length for region '{}'", region.region_id));
        }
        let next_lo = lo.checked_add(region.min_len).ok_or_else(overflow)?;
        let next_hi = hi.checked_add(region.max_len).ok_or_else(overflow)?;
        if read.max_len > 0 && next_hi > read.offset && region.max_len > 0 {
            // Two possible starts before FASTQ base 0 can yield identical
            // read-local endpoints but different source slices.
            if lo == hi && local(next_lo) == local(next_hi) {
                let mut cut = RegionCoordinate::new(region, local(lo), local(next_hi));
                cut.region_offset = (read.offset - lo).max(0);
                exact.push(cut);
            } else {
                uncertain.push(IndeterminateRegion {
                    region_id: region.region_id,
                    start_min: local(lo),
                    start_max: local(hi),
                    stop_min: local(next_lo),
                    stop_max: local(next_hi),
                });
            }
        }
        lo = next_lo;
        hi = next_hi;
    }
    if read.offset > 0 && hi < end {
        return Err(format!(
            "read '{}' offset + max_len exceeds available sequence",
            read.read_id
        ));
    }
    Ok((exact, uncertain))
}

pub(crate) fn index_read_regions(
    read: &Read,
    regions: Vec<Region>,
) -> Result<Vec<RegionCoordinate>, String> {
    if read.offset == 0 {
        // Legacy indexes use the maximum-length layout, even for variable reads.
        return Ok(itx_read(
            project_regions_to_coordinates(regions),
            0,
            read.max_len,
        ));
    }
    let (exact, uncertain) = project_read_regions(read, regions)?;
    if let Some(region) = uncertain.first() {
        return Err(format!("read '{}' offset gives an indeterminate slice of '{}'; resolve variable lengths before indexing", read.read_id, region.region_id));
    }
    Ok(exact)
}

/// Given an ordered list of Regions, produce contiguous RegionCoordinates
/// with half-open ranges [start, stop), where each region spans its max_len.
pub fn project_regions_to_coordinates(regions: Vec<Region>) -> Vec<RegionCoordinate> {
    let mut rcs: Vec<RegionCoordinate> = Vec::new();
    let mut prev: i64 = 0;
    for region in regions.into_iter() {
        let nxt = prev + region.max_len;
        rcs.push(RegionCoordinate::new(region, prev, nxt));
        prev = nxt;
    }
    rcs
}

/// Intersect a list of RegionCoordinates with a read window [read_start, read_stop).
/// Returns only overlapping coordinates, trimmed to the window.
pub fn itx_read(
    region_coordinates: Vec<RegionCoordinate>,
    read_start: i64,
    read_stop: i64,
) -> Vec<RegionCoordinate> {
    let mut new_rcs: Vec<RegionCoordinate> = Vec::new();
    for rc in region_coordinates.into_iter() {
        if read_start >= rc.stop || read_stop <= rc.start {
            continue;
        }

        let mut rc_copy = rc.clone();
        if read_start >= rc_copy.start {
            rc_copy.start = read_start;
        }
        if read_stop < rc_copy.stop {
            rc_copy.stop = read_stop;
        }
        new_rcs.push(rc_copy);
    }
    new_rcs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::region::Region;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::{Read as IoReadTrait, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::thread;

    fn dogma_spec() -> Assay {
        load_spec(&PathBuf::from("tests/fixtures/spec.yaml"))
    }

    #[test]
    fn test_load_spec_reads_gzipped_yaml() {
        let spec = load_spec(&PathBuf::from("tests/fixtures/spec.yaml.gz"));
        assert_eq!(spec.assay_id, "DOGMAseq-DIG");
        assert_eq!(spec.seqspec_version, Some("0.4.0".to_string()));
    }

    #[test]
    fn gzipped_spec_reads_all_members() {
        let yaml = std::fs::read("tests/fixtures/spec.yaml").unwrap();
        let mut data = Vec::new();
        for chunk in yaml.chunks(4096) {
            let mut encoder = GzEncoder::new(&mut data, Compression::fast());
            encoder.write_all(chunk).unwrap();
            encoder.finish().unwrap();
        }
        assert_eq!(load_spec_bytes(&data).unwrap(), dogma_spec());
    }

    #[test]
    fn test_load_spec_source_reads_remote_yaml() {
        let body = std::fs::read("tests/fixtures/spec.yaml").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0_u8; 4096];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        });

        let access = RemoteAccess::anonymous();
        let spec = load_spec_source(&format!("http://{}/spec.yaml", addr), &access).unwrap();
        server.join().unwrap();

        assert_eq!(spec.assay_id, "DOGMAseq-DIG");
    }

    #[test]
    fn test_load_spec_source_reads_remote_gzipped_yaml() {
        let body = std::fs::read("tests/fixtures/spec.yaml").unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&body).unwrap();
        let body = encoder.finish().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0_u8; 4096];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        });

        let access = RemoteAccess::anonymous();
        let spec = load_spec_source(&format!("http://{}/spec.yaml.gz", addr), &access).unwrap();
        server.join().unwrap();

        assert_eq!(spec.assay_id, "DOGMAseq-DIG");
    }

    #[test]
    fn test_validate_source_exists_accepts_remote_spec_source() {
        let body = std::fs::read("tests/fixtures/spec.yaml").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0_u8; 4096];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        });

        let access = RemoteAccess::anonymous();
        let result = validate_source_exists(&format!("http://{}/spec.yaml", addr), &access);
        server.join().unwrap();

        assert!(result.is_ok());
    }

    fn leaf(id: &str, len: i64) -> Region {
        Region::new(
            id.into(),
            "barcode".into(),
            id.into(),
            "fixed".into(),
            "A".repeat(len as usize),
            len,
            len,
            None,
            vec![],
        )
    }

    // ---- complement ----

    #[test]
    fn test_complement_base_standard() {
        assert_eq!(complement_base('A'), 'T');
        assert_eq!(complement_base('T'), 'A');
        assert_eq!(complement_base('C'), 'G');
        assert_eq!(complement_base('G'), 'C');
    }

    #[test]
    fn test_complement_base_iupac() {
        assert_eq!(complement_base('R'), 'Y');
        assert_eq!(complement_base('Y'), 'R');
        assert_eq!(complement_base('S'), 'S');
        assert_eq!(complement_base('W'), 'W');
        assert_eq!(complement_base('K'), 'M');
        assert_eq!(complement_base('M'), 'K');
        assert_eq!(complement_base('B'), 'V');
        assert_eq!(complement_base('V'), 'B');
        assert_eq!(complement_base('D'), 'H');
        assert_eq!(complement_base('H'), 'D');
        assert_eq!(complement_base('N'), 'N');
        assert_eq!(complement_base('X'), 'X');
    }

    #[test]
    fn test_complement_base_unknown() {
        assert_eq!(complement_base('Z'), 'N');
        assert_eq!(complement_base('?'), 'N');
    }

    #[test]
    fn test_complement_seq() {
        assert_eq!(complement_seq("ATCG"), "TAGC");
        assert_eq!(complement_seq("AAAA"), "TTTT");
        assert_eq!(complement_seq(""), "");
    }

    #[test]
    fn test_complement_seq_lowercase() {
        assert_eq!(complement_seq("atcg"), "TAGC");
        assert_eq!(complement_seq("AaTt"), "TTAA");
    }

    // ---- load_spec ----

    #[test]
    fn test_load_spec() {
        let spec = dogma_spec();
        assert_eq!(spec.assay_id, "DOGMAseq-DIG");
        assert_eq!(spec.modalities.len(), 4);
        assert_eq!(spec.sequence_spec.len(), 9); // 2 RNA + 3 ATAC + 2 Protein + 2 Tag
        assert_eq!(spec.library_spec.len(), 4);
    }

    #[test]
    fn test_load_spec_accepts_legacy_scalar_protocol_fields() {
        let spec = load_spec(&PathBuf::from(
            "tests/fixtures/legacy_0_3_scalar_protocols.yaml",
        ));

        assert_eq!(spec.seqspec_version, Some("0.3.0".to_string()));
        assert_eq!(spec.modalities, vec!["rna".to_string()]);

        let sequence_protocol = spec.sequence_protocol.expect("sequence protocol");
        assert_eq!(sequence_protocol.len(), 1);
        assert_eq!(sequence_protocol[0].protocol_id, "NovaSeq");
        assert_eq!(sequence_protocol[0].name, "NovaSeq");
        assert_eq!(sequence_protocol[0].modality, "rna");

        let library_kit = spec.library_kit.expect("library kit");
        assert_eq!(library_kit.len(), 1);
        assert_eq!(library_kit[0].kit_id, "LegacyKit");
        assert_eq!(library_kit[0].name.as_deref(), Some("LegacyKit"));
        assert_eq!(library_kit[0].modality, "rna");
    }

    #[test]
    fn test_load_spec_accepts_legacy_tagged_protocol_objects() {
        let spec = load_spec(&PathBuf::from(
            "tests/fixtures/legacy_0_3_tagged_protocol_objects.yaml",
        ));

        assert_eq!(spec.seqspec_version, Some("0.3.0".to_string()));
        assert_eq!(spec.modalities, vec!["rna".to_string()]);

        let sequence_kit = spec.sequence_kit.expect("sequence kit");
        assert_eq!(sequence_kit.len(), 1);
        assert_eq!(sequence_kit[0].kit_id, "NovaSeq X Series 10B Reagent Kit");
        assert_eq!(
            sequence_kit[0].name.as_deref(),
            Some("NovaSeq X Series 10B Reagent Kit")
        );
        assert_eq!(sequence_kit[0].modality, "rna");

        let library_protocol = spec.library_protocol.expect("library protocol");
        assert_eq!(library_protocol.len(), 1);
        assert_eq!(
            library_protocol[0].protocol_id,
            "single-cell RNA sequencing assay (OBI:0002631)"
        );
        assert_eq!(library_protocol[0].name, "scRNA-seq (Multiome)");
        assert_eq!(library_protocol[0].modality, "rna");
    }

    #[test]
    fn test_load_spec_accepts_legacy_missing_files_and_short_onlist() {
        let spec = load_spec(&PathBuf::from(
            "tests/fixtures/legacy_0_2_missing_fields.yaml",
        ));

        assert_eq!(spec.seqspec_version, Some("0.2.0".to_string()));
        assert_eq!(spec.sequence_spec.len(), 1);
        assert!(spec.sequence_spec[0].files.is_empty());

        let barcode = spec.library_spec[0]
            .get_region_by_id("barcode")
            .into_iter()
            .next()
            .expect("barcode region");
        let onlist = barcode.onlist.expect("barcode onlist");
        assert_eq!(onlist.filename, "whitelist.txt.gz");
        assert_eq!(onlist.md5, "abc123");
        assert_eq!(onlist.file_id, "");
        assert_eq!(onlist.urltype, "local");
    }

    // ---- map_read_id_to_regions ----

    #[test]
    fn test_map_read_id_to_regions_pos() {
        let spec = dogma_spec();
        let result = map_read_id_to_regions(&spec, "rna", "rna_R1");
        assert!(result.is_ok());
        let (r, regions) = result.unwrap();
        assert_eq!(r.read_id, "rna_R1");
        assert_eq!(r.strand, "pos");
        assert_eq!(regions.len(), 4);
        let region_ids: Vec<&str> = regions.iter().map(|r| r.region_id.as_str()).collect();
        assert_eq!(
            region_ids,
            vec!["rna_cell_bc", "rna_umi", "cdna", "rna_truseq_read2"]
        );
    }

    #[test]
    fn test_map_read_id_to_regions_neg() {
        let spec = dogma_spec();
        let result = map_read_id_to_regions(&spec, "rna", "rna_R2");
        assert!(result.is_ok());
        let (r, regions) = result.unwrap();
        assert_eq!(r.read_id, "rna_R2");
        assert_eq!(r.strand, "neg");
        assert_eq!(regions.len(), 4);
        // Negative strand reverses the region order
        let region_ids: Vec<&str> = regions.iter().map(|r| r.region_id.as_str()).collect();
        assert_eq!(
            region_ids,
            vec!["cdna", "rna_umi", "rna_cell_bc", "rna_truseq_read1"]
        );
    }

    #[test]
    fn test_map_read_id_to_regions_invalid_read() {
        let spec = dogma_spec();
        let result = map_read_id_to_regions(&spec, "rna", "nonexistent_read");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not found"));
    }

    #[test]
    fn test_map_read_id_to_regions_invalid_modality() {
        let spec = dogma_spec();
        let result = map_read_id_to_regions(&spec, "nonexistent", "rna_R1");
        assert!(result.is_err());
    }

    // ---- project_regions_to_coordinates ----

    #[test]
    fn test_project_regions_to_coordinates() {
        let regions = vec![leaf("a", 10), leaf("b", 20), leaf("c", 5)];
        let coords = project_regions_to_coordinates(regions);
        assert_eq!(coords.len(), 3);
        assert_eq!(coords[0].start, 0);
        assert_eq!(coords[0].stop, 10);
        assert_eq!(coords[1].start, 10);
        assert_eq!(coords[1].stop, 30);
        assert_eq!(coords[2].start, 30);
        assert_eq!(coords[2].stop, 35);
    }

    // ---- itx_read ----

    #[test]
    fn test_itx_read() {
        let regions = vec![leaf("a", 10), leaf("b", 20), leaf("c", 5)];
        let coords = project_regions_to_coordinates(regions);

        // Read window [5, 25) — should trim a and b, exclude c
        let result = itx_read(coords, 5, 25);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].start, 5);
        assert_eq!(result[0].stop, 10);
        assert_eq!(result[1].start, 10);
        assert_eq!(result[1].stop, 25);
    }

    #[test]
    fn test_itx_read_no_overlap() {
        let regions = vec![leaf("a", 10)];
        let coords = project_regions_to_coordinates(regions);
        let result = itx_read(coords, 20, 30);
        assert!(result.is_empty());
    }

    #[test]
    fn test_itx_read_full_overlap() {
        let regions = vec![leaf("a", 10)];
        let coords = project_regions_to_coordinates(regions);
        let result = itx_read(coords, 0, 100);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].start, 0);
        assert_eq!(result[0].stop, 10);
    }

    // ---- read_local_list ----

    #[test]
    fn test_onlist_values_skip_blank_lines_and_feature_labels() {
        let rows = "  AAA\tfeature-1\r\n   \nCCC label\rGGG\n";
        assert_eq!(onlist_values(rows), ["AAA", "CCC", "GGG"]);
        let path = Path::new("tests/fixtures/protein_feature_barcodes.txt");
        assert_eq!(read_local_list(path).unwrap()[0], "AACCCACCGTTGTTA");
    }

    #[test]
    fn test_read_local_list_plain() {
        let path = PathBuf::from("tests/fixtures/onlist_joined.txt");
        let result = read_local_list(&path).unwrap();
        assert_eq!(result.len(), 736320);
        assert_eq!(result[0], "AAACAGCCAAACAACA");
    }

    #[test]
    fn test_read_local_list_gz() {
        let path = PathBuf::from("tests/fixtures/RNA-737K-arc-v1.txt.gz");
        let result = read_local_list(&path).unwrap();
        assert_eq!(result.len(), 736320);
    }

    #[test]
    fn test_read_local_list_gz_fallback() {
        // Try path without .gz extension — read_local_list should find the .gz variant
        let path = PathBuf::from("tests/fixtures/RNA-737K-arc-v1.txt");
        let result = read_local_list(&path).unwrap();
        assert_eq!(result.len(), 736320);
    }

    #[test]
    fn test_read_local_list_not_found() {
        let path = PathBuf::from("tests/fixtures/nonexistent.txt");
        let result = read_local_list(&path);
        assert!(result.is_err());
    }

    #[test]
    fn test_local_onlist_locator_prefers_url_when_present() {
        let onlist = Onlist::new(
            "ol1".into(),
            "display.txt".into(),
            "txt".into(),
            0,
            "nested/whitelist.txt".into(),
            "local".into(),
            String::new(),
        );

        assert_eq!(
            local_onlist_locator(&onlist).unwrap(),
            "nested/whitelist.txt"
        );
    }

    #[test]
    fn test_local_onlist_locator_errors_when_url_is_empty() {
        let onlist = Onlist::new(
            "ol1".into(),
            "display.txt".into(),
            "txt".into(),
            0,
            String::new(),
            "local".into(),
            String::new(),
        );

        assert_eq!(
            local_onlist_locator(&onlist).unwrap_err(),
            "local onlist 'display.txt' has empty url"
        );
    }

    #[test]
    fn test_local_resource_url_errors_when_url_is_empty() {
        assert_eq!(
            local_resource_url("", "display.fastq.gz", "file").unwrap_err(),
            "local file 'display.fastq.gz' has empty url"
        );
    }
}

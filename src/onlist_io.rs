//! Read the reference as stored, then interpret it in library orientation.
//! Verify exact bytes before normalizing text, selecting a column, or projecting a read.
mod table;

use crate::{onlist::Onlist, region::Region, utils};
use anyhow::{anyhow, bail, ensure, Context, Result};
use flate2::read::MultiGzDecoder;
use std::borrow::Cow;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Keep the original bytes for callers that record provenance. Sequences are
/// upper case, in file order, with duplicates intact.
#[derive(Debug)]
pub struct LoadedOnlist {
    pub bytes: Vec<u8>,
    pub entries: Vec<String>,
}

/// Use a compressed sibling only when the requested path is absent.
pub fn with_gzip_fallback(path: &Path) -> PathBuf {
    if !path.as_os_str().as_encoded_bytes().ends_with(b".gz")
        && matches!(path.try_exists(), Ok(false))
    {
        let mut gz = path.as_os_str().to_owned();
        gz.push(".gz");
        if Path::new(&gz).is_file() {
            return gz.into();
        }
    }
    path.to_owned()
}

pub fn local_path(list: &Onlist, base: Option<&Path>) -> Result<PathBuf> {
    let path = Path::new(utils::local_onlist_locator(list).map_err(|e| anyhow!(e))?);
    let path = if path.is_absolute() {
        path.to_owned()
    } else if let Some(base) = base {
        base.join(path)
    } else {
        bail!(
            "cannot resolve local onlist '{}' without a local seqspec source",
            list.filename
        );
    };
    Ok(with_gzip_fallback(&path))
}

fn bounded_read(reader: impl Read, label: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "{label} exceeds 256 MiB");
    Ok(bytes)
}

fn decode<'a>(bytes: &'a [u8], expected: &str) -> Result<Cow<'a, str>> {
    let gzip = bytes.starts_with(&[0x1f, 0x8b]);
    let text = if gzip {
        let decoded = bounded_read(MultiGzDecoder::new(bytes), "decompressed onlist")?;
        Cow::Owned(String::from_utf8(decoded)?)
    } else {
        Cow::Borrowed(std::str::from_utf8(bytes)?)
    };
    if !expected.is_empty() {
        // SeqSpec records the uncompressed MD5. Some existing exporters
        // instead record the compressed file's digest. Never hash parsed rows.
        let stored = format!("{:x}", md5::compute(bytes));
        if !stored.eq_ignore_ascii_case(expected) {
            ensure!(
                gzip,
                "onlist MD5 mismatch: expected {expected}, got {stored}"
            );
            let decoded = format!("{:x}", md5::compute(text.as_bytes()));
            ensure!(decoded.eq_ignore_ascii_case(expected),
                "onlist MD5 mismatch: expected {expected}, got {stored} (stored) or {decoded} (uncompressed)");
        }
    }
    Ok(text)
}

/// A path override changes the file location, never the region's checksum.
pub fn load(path: &Path, region: &Region) -> Result<LoadedOnlist> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    ensure!(file.metadata()?.is_file(), "not a file: {}", path.display());
    read(file, region)
}

/// The caller supplies transport and credentials for non-local resources.
pub fn read(reader: impl Read, region: &Region) -> Result<LoadedOnlist> {
    let list = region
        .onlist
        .as_ref()
        .context("onlist region has no resource")?;
    let bytes = bounded_read(reader, "onlist file")?;
    let entries = parse_sequences(region, &decode(&bytes, &list.md5)?)?;
    Ok(LoadedOnlist { bytes, entries })
}

/// Parse a decoded resource. Validate every entry before projection, length
/// selection or deduplication. Never select a column by looking at the reads.
pub fn parse_sequences(region: &Region, text: &str) -> Result<Vec<String>> {
    // Preserve empty outer TSV fields until after column selection.
    let lines = text
        .lines()
        .filter(|s| !s.trim().is_empty() && !s.trim_start().starts_with('#'));
    let mut entries = Vec::new();
    if lines.clone().any(|line| line.contains([',', '\t'])) {
        entries = table::parse(region, lines.collect())?;
    } else {
        for value in lines.map(str::trim) {
            validate(value, region, None)?;
            entries.push(value.to_ascii_uppercase());
        }
    }
    ensure!(
        !entries.is_empty(),
        "onlist for region '{}' contains no sequence entries",
        region.region_id
    );
    Ok(entries)
}

fn is_concrete_dna(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| matches!(b.to_ascii_uppercase(), b'A' | b'C' | b'G' | b'T'))
}

fn field_matches_region(value: &str, region: &Region) -> bool {
    is_concrete_dna(value) && (region.min_len..=region.max_len).contains(&(value.len() as i64))
}

fn validate(value: &str, region: &Region, row: Option<usize>) -> Result<()> {
    if !field_matches_region(value, region) {
        let at = row.map_or(String::new(), |r| format!(" in data row {r}"));
        bail!("invalid onlist sequence '{value}' for region '{}'{at}: expected A/C/G/T and length {}..={}, got entry length {}",
            region.region_id, region.min_len, region.max_len, value.len());
    }
    Ok(())
}

// Legacy list utilities have no region metadata. Retain their first-field
// semantics, including non-DNA labels, case, order and duplicate rows.
pub(crate) fn read_values(reader: impl Read, md5: &str) -> Result<Vec<String>> {
    let bytes = bounded_read(reader, "onlist file")?;
    Ok(decode(&bytes, md5)?
        .split(['\n', '\r'])
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect())
}

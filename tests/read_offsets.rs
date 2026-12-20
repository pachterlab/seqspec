use seqspec::assay::Assay;
use seqspec::read::Read;
use seqspec::seqspec_index::{try_format_index, try_seqspec_index};
use seqspec::utils::{load_spec_bytes, load_spec_path};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Deserialize)]
struct Example {
    path: String,
    modalities: BTreeMap<String, Expected>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Expected {
    Tab(String),
    Error(String),
}

#[test]
fn all_legacy_examples_keep_their_read_indexes() {
    // Captured before introducing offset: index -s read -t tab, by modality.
    // Some examples intentionally have missing references. Keep those errors.
    let examples: Vec<Example> =
        serde_json::from_str(include_str!("fixtures/legacy_read_indexes.json")).unwrap();
    assert_eq!(examples.len(), 63);
    let (mut ok, mut failed) = (0, 0);
    for Example { path, modalities } in examples {
        let mut spec = load_spec_path(Path::new(&path)).unwrap();
        assert_eq!(spec.modalities.len(), modalities.len(), "{path}");
        for read in &mut spec.sequence_spec {
            assert_eq!(read.offset, 0, "{path}");
            let mut json = serde_json::to_value(&*read).unwrap();
            assert!(json.get("offset").is_none());
            json["offset"] = 0.into();
            *read = serde_json::from_value(json).unwrap();
        }
        for (modality, expected) in modalities {
            let result = try_seqspec_index(&spec, &modality, &[], "read", false);
            match expected {
                Expected::Tab(tab) => {
                    let coords = result.unwrap();
                    assert_eq!(
                        try_format_index(&coords, "tab", None).unwrap(),
                        tab,
                        "{path} {modality}"
                    );
                    ok += 1;
                }
                Expected::Error(error) => {
                    assert_eq!(result.unwrap_err(), error, "{path} {modality}");
                    failed += 1;
                }
            }
        }
    }
    assert_eq!((ok, failed), (82, 5));
}

#[test]
fn offset_survives_both_loaders_and_rejects_lossy_input() {
    let mut spec = load_spec_path(Path::new("tests/fixtures/spec.yaml")).unwrap();
    spec.sequence_spec[0].offset = 1;
    assert!(spec.to_bytes().is_err());
    let mut doc = serde_json::to_value(&spec).unwrap();
    assert!(load_spec_bytes(doc.to_string().as_bytes()).is_err());
    spec.seqspec_version = Some("0.6.0".into());
    assert_eq!(load_spec_bytes(&spec.to_bytes().unwrap()).unwrap(), spec);
    assert_eq!(Assay::from_json(&spec.to_json().unwrap()).unwrap(), spec);
    doc["seqspec_version"] = "0.6.0".into();
    for invalid in serde_json::json!([-1, 0.5, 1.0, "1", null, true, 9223372036854775808u64])
        .as_array()
        .unwrap()
    {
        doc["sequence_spec"][0]["offset"] = invalid.clone();
        let text = doc.to_string();
        assert!(load_spec_bytes(text.as_bytes()).is_err(), "{invalid}");
        assert!(Assay::from_json(&text).is_err(), "{invalid}");
    }
}

#[test]
fn read_boundaries_are_checked_in_both_directions() {
    let mut read = Read::new(
        "R1".into(),
        "R1".into(),
        "rna".into(),
        "P".into(),
        4,
        4,
        "pos".into(),
        vec![],
    );
    read.offset = 2;
    assert_eq!(read.window(6, 8).unwrap(), (10, 14));
    assert!(read.window(0, i64::MAX).is_err());
    read.strand = "neg".into();
    assert_eq!(read.window(6, 8).unwrap(), (0, 4));
    read.offset = i64::MAX;
    assert!(read.window(0, 1).is_err());
}

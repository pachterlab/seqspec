use seqspec::seqspec_check::seqspec_check_without_external;
use seqspec::seqspec_file::seqspec_file;
use seqspec::seqspec_index::seqspec_index;
use seqspec::seqspec_modify::seqspec_modify;
use seqspec::seqspec_upgrade::seqspec_upgrade;
use seqspec::utils::{load_spec, load_spec_bytes};
use serde_json::json;
use std::path::Path;

fn dogma() -> seqspec::assay::Assay {
    load_spec(Path::new("tests/fixtures/spec.yaml"))
}

#[test]
fn upgrade_preserves_populated_resources() {
    let spec = dogma();
    let files = spec.sequence_spec[0].files.clone();
    let lists = |s: &seqspec::assay::Assay| {
        s.get_libspec("rna")
            .unwrap()
            .get_onlist_regions()
            .into_iter()
            .map(|region| region.onlist.unwrap())
            .collect::<Vec<_>>()
    };
    let before = lists(&spec);
    assert!(!before.is_empty());
    let upgraded = seqspec_upgrade(spec, "0.2.0");
    assert_eq!(upgraded.sequence_spec[0].files, files);
    assert_eq!(lists(&upgraded), before);
}

#[test]
fn modify_read_keeps_files_without_explicit_ids() {
    let patch = json!({"read_id":"rna_R1", "files":[
        {"filename":"lane1/R1.fastq.gz"},
        {"filename":"lane2/R1.fastq.gz", "file_id":"lane2"}
    ]});
    let spec = seqspec_modify(dogma(), "rna", vec![patch], "read");
    let reads = spec.get_seqspec("rna");
    let files = &reads[0].files;
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].file_id, "R1.fastq.gz");
    assert_eq!(files[0].urltype, "local");
    assert_eq!(files[1].file_id, "lane2");
}

#[test]
fn primer_must_be_in_the_reads_modality() {
    let mut spec = dogma();
    let primer = spec.get_seqspec("atac")[0].primer_id.clone();
    let read = spec
        .sequence_spec
        .iter_mut()
        .find(|r| r.modality == "rna")
        .unwrap();
    read.primer_id = primer;
    assert!(seqspec_check_without_external(&spec)
        .iter()
        .any(|e| e.error_type == "check_primer_ids_in_region_ids"));
}

#[test]
fn modify_shared_id_respects_modality() {
    let mut spec = dogma();
    let kits = spec.sequence_kit.as_mut().unwrap();
    let mut second = kits[0].clone();
    kits[0].modality = "atac".into();
    let first = kits[0].clone();
    second.modality = "rna".into();
    kits[1] = second;
    let patch = json!({"kit_id": first.kit_id, "name": "changed"});
    let updated = seqspec_modify(spec, "rna", vec![patch], "seqkit");
    let kits = updated.sequence_kit.unwrap();
    assert_eq!(kits[0], first);
    assert_eq!(kits[1].name.as_deref(), Some("changed"));
}

#[test]
fn check_reports_library_order_missing_modality_and_read_lengths() {
    let mut spec = dogma();
    spec.library_spec.reverse();
    spec.sequence_spec[0].min_len = spec.sequence_spec[0].max_len + 1;
    let issues = seqspec_check_without_external(&spec);
    for kind in ["check_region_ids_modalities", "check_read_lengths"] {
        assert!(
            issues
                .iter()
                .any(|e| e.error_type == kind && e.severity == "error"),
            "{kind}"
        );
    }
    spec.library_spec.reverse();
    spec.library_spec.pop();
    assert!(seqspec_check_without_external(&spec)
        .iter()
        .any(|e| e.error_type == "check_region_ids_modalities"));
}

#[test]
fn negative_placeholder_length_can_be_reported_by_check() {
    let mut spec = serde_json::to_value(dogma()).unwrap();
    let region = &mut spec["library_spec"][0]["regions"][0];
    region["min_len"] = json!(-1);
    region["sequence_type"] = json!("random");
    region.as_object_mut().unwrap().remove("sequence");
    let mut spec = load_spec_bytes(&serde_json::to_vec(&spec).unwrap()).unwrap();
    assert!(seqspec_check_without_external(&spec)
        .iter()
        .any(|e| e.error_type == "check_schema"));
    spec.update_spec();
    assert_eq!(spec.library_spec[0].regions[0].min_len, -1);
}

#[test]
fn file_selectors_use_ids_then_filenames_and_follow_read_order() {
    let mut spec = dogma();
    spec.sequence_spec.retain(|r| r.modality == "rna");
    spec.sequence_spec.reverse();
    for read in &mut spec.sequence_spec {
        read.files[0].file_id = format!("{}-id", read.read_id);
    }
    let r2 = &spec.sequence_spec[0];
    for id in [&r2.files[0].file_id, &r2.files[0].filename] {
        let ids = vec![id.clone()];
        let files = seqspec_file(&spec, "rna", Some(&ids), "file");
        assert_eq!(files.get("rna_R2"), Some(&r2.files));
        let coords = seqspec_index(&spec, "rna", &ids, "file", &false);
        assert_eq!(coords[0].query_id, "rna_R2-id");
    }
    let indices = seqspec_index(&spec, "rna", &[], "file", &false);
    assert_eq!(
        indices
            .iter()
            .map(|c| c.query_id.as_str())
            .collect::<Vec<_>>(),
        ["rna_R2-id", "rna_R1-id"]
    );
    spec.sequence_spec[1].files[0].filename = "rna_R2-id".into();
    let ids = vec!["rna_R2-id".into()];
    assert_eq!(seqspec_file(&spec, "rna", Some(&ids), "file").len(), 1);
}

#[test]
fn reversed_index_changes_only_region_order() {
    let spec = dogma();
    let ids = vec!["rna_R1".into()];
    let mut fwd = seqspec_index(&spec, "rna", &ids, "read", &false);
    let rev = seqspec_index(&spec, "rna", &ids, "read", &true);
    assert!(fwd[0].rcv.len() > 1);
    fwd[0].rcv.reverse();
    assert_eq!(rev[0].rcv, fwd[0].rcv);
    assert_eq!(rev[0].strand, fwd[0].strand);
}

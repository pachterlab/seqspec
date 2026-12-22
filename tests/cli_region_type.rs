use serde_yaml::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn unique_temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("seqspec-{name}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_cli(args: &[&str]) -> Output {
    let output = run_cli_raw(args);
    assert!(
        output.status.success(),
        "command failed: {:?}\nstdout:\n{}\nstderr:\n{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn run_cli_raw(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_seqspec"))
        .args(args)
        .current_dir(repo_root())
        .output()
        .unwrap()
}

fn copy_onlist_fixture(dir: &Path) -> PathBuf {
    let fixture_dir = repo_root().join("tests/fixtures/onlist_issue_68");
    for name in ["spec.yaml", "barcode_a.txt", "barcode_b.txt"] {
        fs::copy(fixture_dir.join(name), dir.join(name)).unwrap();
    }
    fs::write(dir.join("rna_read.fastq.gz"), "").unwrap();
    dir.join("spec.yaml")
}

#[test]
fn split_preserves_dates_and_defaults_in_legacy_output() {
    let dir = unique_temp_dir("split").join("pieces");
    run_cli(&[
        "split",
        "-o",
        dir.to_str().unwrap(),
        "tests/fixtures/legacy_0_2_missing_fields.yaml",
    ]);
    let yaml = fs::read_to_string(dir.join("pieces.rna.yaml")).unwrap();
    assert!(yaml.contains("\ndate: '2024-01-01'\n"));
    let data: Value = serde_yaml::from_str(&yaml).unwrap();
    assert_eq!(data["library_kit"], Value::Sequence(vec![]));
    assert_eq!(data["library_spec"][0]["min_len"], 16);
}

#[test]
fn split_rejects_missing_library_before_writing_any_outputs() {
    let dir = unique_temp_dir("bad-split");
    let target = dir.join("spec.yaml");
    let output = dir.join("pieces");
    let mut spec: Value =
        serde_yaml::from_str(&fs::read_to_string("tests/fixtures/spec.yaml").unwrap()).unwrap();
    spec["library_spec"].as_sequence_mut().unwrap().pop();
    fs::write(&target, serde_yaml::to_string(&spec).unwrap()).unwrap();
    let result = run_cli_raw(&[
        "split",
        "-o",
        output.to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("Modality 'atac' does not exist"),
        "{stderr}"
    );
    assert!(!stderr.contains("panicked"));
    assert!(!output.exists());
}

#[test]
fn format_preserves_dates_and_formats_legacy_input_in_place() {
    let dir = unique_temp_dir("format");
    let target = dir.join("spec.yaml");
    let path = target.to_str().unwrap();
    fs::copy("tests/fixtures/legacy_0_2_missing_fields.yaml", &target).unwrap();
    let stdout = run_cli(&["format", path]);
    let result = run_cli(&["format", "-o", path, path]);
    assert!(result.stdout.is_empty());
    let yaml = fs::read_to_string(&target).unwrap();
    assert!(yaml.contains("\ndate: '2024-01-01'\n"));
    assert_eq!(stdout.stdout, format!("{yaml}\n").as_bytes());
    let data: Value = serde_yaml::from_str(&yaml).unwrap();
    for key in [
        "sequence_protocol",
        "sequence_kit",
        "library_protocol",
        "library_kit",
    ] {
        assert_eq!(data[key], Value::Sequence(vec![]));
    }
    assert_eq!(data["library_spec"][0]["min_len"], 16);
    run_cli(&["format", "-o", path, path]);
    assert_eq!(fs::read_to_string(&target).unwrap(), yaml);
}

#[test]
fn format_keeps_output_intact_on_input_errors() {
    let dir = unique_temp_dir("bad-format");
    let target = dir.join("spec.yaml");
    let path = target.to_str().unwrap();
    let invalid = "library_spec: [\n";
    fs::write(&target, invalid).unwrap();
    let result = run_cli_raw(&["format", "-o", path, path]);
    assert_eq!(result.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&result.stderr).contains("panicked"));
    assert_eq!(fs::read_to_string(&target).unwrap(), invalid);
}

#[test]
fn methods_preserves_whitespace_and_rejects_missing_modalities_before_writing() {
    let source = "tests/fixtures/spec.yaml";
    let dir = unique_temp_dir("methods");
    let target = dir.join("methods.txt");
    let path = target.to_str().unwrap();
    let result = run_cli(&["methods", "-m", "rna", "-o", path, source]);
    assert!(result.stdout.is_empty());
    let text = fs::read_to_string(&target).unwrap();
    assert!(text.contains(".\n\n\nSequence structure\n\n"));
    assert!(text.contains("Read 1:\n  - File 1: rna_R1_SRR18677638.fastq.gz\n"));
    let stdout = run_cli(&["methods", "-m", "rna", source]);
    assert_eq!(stdout.stdout, format!("{text}\n").as_bytes());

    let error = run_cli_raw(&["methods", "-m", "missing", "-o", path, source]);
    assert_eq!(error.status.code(), Some(1));
    assert!(error.stdout.is_empty());
    assert_eq!(error.stderr, b"Modality 'missing' does not exist\n");
    assert_eq!(fs::read_to_string(&target).unwrap(), text);
}

#[test]
fn info_preserves_order_and_json_file_terminator() {
    let source = "tests/fixtures/spec.yaml";
    let dir = unique_temp_dir("info-output");
    let target = dir.join("info.json");
    let file = target.to_str().unwrap();
    let stdout = run_cli(&["info", source, "-k", "library_spec", "-f", "json"]);
    let result = run_cli(&[
        "info",
        source,
        "-k",
        "library_spec",
        "-f",
        "json",
        "-o",
        file,
    ]);
    assert!(result.stdout.is_empty());
    let json = fs::read_to_string(&target).unwrap();
    assert!(json.starts_with("{\n    \"protein\": [\n"));
    assert!(json.ends_with('}'));
    assert_eq!(stdout.stdout, format!("{json}\n").as_bytes());

    let meta = run_cli(&["info", source]);
    let tab = String::from_utf8(meta.stdout).unwrap();
    assert!(tab.contains("100\\u2009cycles"));
    assert!(tab.contains("\t[{'protocol_id': 'Illumina NovaSeq"));
}

#[test]
fn info_preserves_legacy_empty_protocol_and_kit_fields() {
    let result = run_cli(&[
        "info",
        "tests/fixtures/legacy_0_2_missing_fields.yaml",
        "-f",
        "json",
    ]);
    let meta: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    for field in [
        "sequence_protocol",
        "sequence_kit",
        "library_protocol",
        "library_kit",
    ] {
        assert_eq!(meta[field], serde_json::json!([]));
    }
}

#[test]
fn index_reports_missing_references_without_panicking() {
    for (selector, id, source, expected) in [
        (
            "read",
            "R1.fastq.gz",
            "docs/examples/assays/parse_wt_v2.spec.yaml",
            "generic_primer1",
        ),
        ("region", "absent", "tests/fixtures/spec.yaml", "absent"),
    ] {
        let result = run_cli_raw(&["index", "-m", "rna", "-s", selector, "-i", id, source]);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(stderr.contains(expected), "{stderr}");
        assert!(!stderr.contains("panicked"));
    }
}

#[test]
fn index_reports_format_errors_before_opening_output() {
    let dir = unique_temp_dir("index-format");
    let out = dir.join("keep.txt");
    fs::write(&out, "original\n").unwrap();
    for (selector, tool) in [
        ("region", "fgbio"),
        ("read", "chromap"),
        ("read", "starsolo"),
        ("read", "seqkit"),
    ] {
        let result = run_cli_raw(&[
            "index",
            "-m",
            "rna",
            "-s",
            selector,
            "-t",
            tool,
            "-o",
            out.to_str().unwrap(),
            "docs/examples/assays/share_seq.spec.yaml",
        ]);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(1), "{tool}: {stderr}");
        assert!(result.stdout.is_empty());
        assert!(stderr.contains("Cannot format index"), "{tool}: {stderr}");
        assert!(!stderr.contains("panicked"));
        assert_eq!(fs::read_to_string(&out).unwrap(), "original\n");
    }
}

#[test]
fn splitcode_uses_first_seen_order_in_each_orientation() {
    let result = run_cli(&[
        "index",
        "-m",
        "RNA",
        "-i",
        "R2.fastq.gz",
        "-t",
        "splitcode",
        "docs/examples/assays/split_seq.spec.yaml",
    ]);
    let output = String::from_utf8(result.stdout).unwrap();
    let rows: Vec<_> = output
        .lines()
        .take_while(|s| s.starts_with("@extract"))
        .collect();
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[0], "@extract <f_umi[10]>8{linker-3f}");
    assert_eq!(rows[2], "@extract <~c_umi[10]>8{linker-3c}");
    assert_eq!(rows[4], "@extract <r_barcode[8]>{linker-2r},{linker-2r}<r_barcode[8]>{linker-3r},{linker-3r}<r_barcode[8]>");
    assert_eq!(rows[7], "@extract {linker-3rc}8<~rc_umi[10]>");
}

#[test]
fn no_overlap_keeps_disjoint_zero_offset_mates_without_fastqs() {
    let mut spec =
        seqspec::utils::load_spec(Path::new("tests/fixtures/check_overlap_warning/spec.yaml"));
    // R1 covers the barcode and the first UMI base. R2 covers the last two.
    for (read, len) in spec.sequence_spec.iter_mut().zip([5, 2]) {
        read.min_len = len;
        read.max_len = len;
        read.files.clear();
    }
    let path = unique_temp_dir("disjoint-mates").join("spec.yaml");
    fs::write(&path, spec.to_bytes().unwrap()).unwrap();
    let source = path.to_str().unwrap();
    let check = run_cli(&["check", "--skip", "external", source]);
    assert!(!String::from_utf8_lossy(&check.stdout).contains("both cover"));
    let index = run_cli(&[
        "index",
        "-s",
        "read",
        "-m",
        "rna",
        "-t",
        "kb",
        "--no-overlap",
        source,
    ]);
    assert_eq!(index.stdout, b"0,0,4:0,4,5,1,0,2:\n");
}

#[test]
fn file_uses_read_order_and_does_not_truncate_uneven_lanes() {
    let dir = unique_temp_dir("file-order");
    let path = dir.join("spec.yaml");
    let source = path.to_str().unwrap();
    let mut spec = seqspec::utils::load_spec(Path::new("tests/fixtures/spec.yaml"));
    spec.sequence_spec.retain(|r| r.modality == "rna");
    spec.sequence_spec.reverse();
    for read in &mut spec.sequence_spec {
        read.files[0].file_id = format!("{}-id", read.read_id);
    }
    fs::write(&path, spec.to_bytes().unwrap()).unwrap();
    let paired = run_cli(&["file", "-m", "rna", "-f", "paired", source]);
    assert_eq!(paired.stdout, b"rna_R2-id\trna_R1-id\n");

    let mut extra = spec.sequence_spec[1].files[0].clone();
    extra.file_id = "extra".into();
    spec.sequence_spec[1].files.push(extra);
    fs::write(&path, spec.to_bytes().unwrap()).unwrap();
    for format in ["list", "json"] {
        let result = run_cli(&["file", "-m", "rna", "-f", format, source]);
        assert!(String::from_utf8_lossy(&result.stdout).contains("extra"));
    }
    for format in ["paired", "interleaved", "index"] {
        let result = run_cli_raw(&["file", "-m", "rna", "-f", format, source]);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("same number"));
    }
}

#[test]
fn onlist_join_preserves_output_if_an_input_is_missing() {
    let dir = unique_temp_dir("missing-onlist");
    let source = copy_onlist_fixture(&dir);
    fs::remove_file(dir.join("barcode_a.txt")).unwrap();
    let output = dir.join("joined.txt");
    fs::write(&output, "existing\n").unwrap();
    let result = run_cli_raw(&[
        "onlist",
        "-m",
        "rna",
        "-s",
        "read",
        "-i",
        "rna_read",
        "-f",
        "product",
        "-o",
        output.to_str().unwrap(),
        source.to_str().unwrap(),
    ]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("barcode_a.txt"));
    assert_eq!(fs::read_to_string(output).unwrap(), "existing\n");
}

#[test]
fn invalid_file_replacement_does_not_overwrite_output() {
    let dir = unique_temp_dir("invalid-files");
    let source = copy_onlist_fixture(&dir);
    let output = dir.join("output.yaml");
    fs::write(&output, "existing\n").unwrap();
    let result = run_cli_raw(&[
        "modify",
        "-m",
        "rna",
        "-k",
        r#"[{"read_id":"rna_read","files":[{"filename":"file1"},{}]}]"#,
        "-o",
        output.to_str().unwrap(),
        source.to_str().unwrap(),
    ]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("file_id or filename"));
    assert_eq!(fs::read_to_string(output).unwrap(), "existing\n");
}

#[test]
fn insert_single_region_keeps_the_parent() {
    let payload = r#"{"region_id":"parent","sequence_type":"joined","regions":[{"region_id":"child","sequence_type":"fixed","sequence":"A","min_len":1,"max_len":1}]}"#;
    let result = run_cli(&[
        "insert",
        "-m",
        "rna",
        "-s",
        "region",
        "-r",
        payload,
        "tests/fixtures/onlist_issue_68/spec.yaml",
    ]);
    let data: Value = serde_yaml::from_slice(&result.stdout).unwrap();
    let parent = &data["library_spec"][0]["regions"][0];
    assert_eq!(parent["region_id"], "parent");
    assert_eq!(parent["regions"][0]["region_id"], "child");
}

#[test]
fn gzipped_onlist_reads_all_members() {
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    let dir = unique_temp_dir("onlist-gzip");
    let path = dir.join("barcode.txt.gz");
    let mut members = Vec::new();
    for line in ["AAAA\n", "CCCC\n"] {
        let mut writer = GzEncoder::new(&mut members, Compression::default());
        writer.write_all(line.as_bytes()).unwrap();
        writer.finish().unwrap();
    }
    fs::write(&path, members).unwrap();
    assert_eq!(
        seqspec::utils::read_local_list(&path).unwrap(),
        ["AAAA", "CCCC"]
    );
}

#[test]
fn insert_keeps_a_nested_onlist() {
    let payload = r#"[{"region_id":"joined","sequence_type":"joined","regions":[{"region_id":"bc","sequence_type":"onlist","min_len":2,"max_len":2,"onlist":{"filename":"name.txt","url":"lists/actual.txt","md5":"abc"}}]}]"#;
    let result = run_cli(&[
        "insert",
        "-m",
        "rna",
        "-s",
        "region",
        "-r",
        payload,
        "tests/fixtures/onlist_issue_68/spec.yaml",
    ]);
    let data: Value = serde_yaml::from_slice(&result.stdout).unwrap();
    let ol = &data["library_spec"][0]["regions"][0]["regions"][0]["onlist"];
    assert_eq!(ol["url"], "lists/actual.txt");
    assert_eq!(ol["md5"], "abc");
    assert_eq!(ol["urltype"], "local");
}

#[test]
fn rust_cli_check_exit_status_tracks_error_diagnostics() {
    let dir = unique_temp_dir("cli-check-exit-status");
    let source = copy_onlist_fixture(&dir);

    let valid = run_cli_raw(&["check", "-s", "igvf_onlist_skip", source.to_str().unwrap()]);
    assert!(
        valid.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&valid.stdout),
        String::from_utf8_lossy(&valid.stderr)
    );

    let invalid = dir.join("invalid-region-type.yaml");
    let mut data: Value = serde_yaml::from_str(&fs::read_to_string(&source).unwrap()).unwrap();
    data["library_spec"][0]["regions"][0]["region_type"] = Value::Sequence(vec![]);
    fs::write(&invalid, serde_yaml::to_string(&data).unwrap()).unwrap();

    let result = run_cli_raw(&["check", "-s", "igvf_onlist_skip", invalid.to_str().unwrap()]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stdout).contains("region_type"));
}

#[test]
fn rust_cli_check_can_skip_external_resources() {
    let dir = unique_temp_dir("cli-check-skip-external");
    let source = copy_onlist_fixture(&dir);
    fs::remove_file(dir.join("rna_read.fastq.gz")).unwrap();

    let result = run_cli_raw(&["check", "--skip", "external", source.to_str().unwrap()]);

    assert!(
        result.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!String::from_utf8_lossy(&result.stdout).contains("does not exist"));
}

#[test]
fn rust_cli_region_type_ontology_roundtrip_and_queries() {
    let dir = unique_temp_dir("cli-region-type-onlist");
    let source = copy_onlist_fixture(&dir);
    let upgraded = dir.join("upgraded.yaml");

    run_cli(&[
        "upgrade",
        "-o",
        upgraded.to_str().unwrap(),
        source.to_str().unwrap(),
    ]);

    let upgraded_text = fs::read_to_string(&upgraded).unwrap();
    let upgraded_data: Value = serde_yaml::from_str(&upgraded_text).unwrap();
    assert_eq!(upgraded_data["seqspec_version"].as_str().unwrap(), "0.5.0");
    assert_eq!(
        upgraded_data["library_spec"][0]["regions"][0]["region_type"][0]
            .as_str()
            .unwrap(),
        "RGN:partition:cell"
    );

    let found = run_cli(&[
        "find",
        "-m",
        "rna",
        "-s",
        "region-type",
        "-i",
        "RGN:partition:cell",
        upgraded.to_str().unwrap(),
    ]);
    let found_text = String::from_utf8(found.stdout).unwrap();
    assert!(!found_text.contains("!!python"));
    let found_regions: Value = serde_yaml::from_str(&found_text).unwrap();
    let region_ids = found_regions
        .as_sequence()
        .unwrap()
        .iter()
        .map(|region| region["region_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(region_ids, vec!["barcode_a", "barcode_b"]);

    let onlist = run_cli(&[
        "onlist",
        "-m",
        "rna",
        "-s",
        "region-type",
        "-i",
        "RGN:partition:cell",
        upgraded.to_str().unwrap(),
    ]);
    let onlist_names = String::from_utf8(onlist.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            Path::new(line)
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_string()
        })
        .collect::<Vec<_>>();
    assert_eq!(onlist_names, vec!["barcode_b.txt", "barcode_a.txt"]);

    let joined = dir.join("joined.txt");
    run_cli(&[
        "onlist",
        "-m",
        "rna",
        "-s",
        "region-type",
        "-i",
        "RGN:partition:cell",
        "-f",
        "product",
        "-o",
        joined.to_str().unwrap(),
        upgraded.to_str().unwrap(),
    ]);
    let joined_lines = fs::read_to_string(joined)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert_eq!(joined_lines, vec!["TTAA", "TTAC", "TGAA", "TGAC"]);
}

#[test]
fn rust_cli_region_type_ontology_index_and_file_outputs() {
    let dir = unique_temp_dir("cli-region-type-index");
    let upgraded = dir.join("dogma-upgraded.yaml");
    let source = repo_root().join("tests/fixtures/spec.yaml");

    run_cli(&[
        "upgrade",
        "-o",
        upgraded.to_str().unwrap(),
        source.to_str().unwrap(),
    ]);

    let files = run_cli(&[
        "file",
        "-m",
        "rna",
        "-s",
        "region-type",
        "-i",
        "RGN:partition:cell",
        "-f",
        "list",
        "-k",
        "file_id",
        upgraded.to_str().unwrap(),
    ]);
    assert_eq!(
        String::from_utf8(files.stdout).unwrap().trim(),
        "rna_cell_bc\tRNA-737K-arc-v1.txt\tRNA-737K-arc-v1.txt"
    );

    let fgbio = run_cli(&[
        "index",
        "-m",
        "rna",
        "-s",
        "read",
        "-i",
        "rna_R1,rna_R2",
        "-t",
        "fgbio",
        upgraded.to_str().unwrap(),
    ]);
    assert_eq!(
        String::from_utf8(fgbio.stdout).unwrap().trim(),
        "16C12M 102T"
    );

    let seqkit = run_cli(&[
        "index",
        "-m",
        "rna",
        "-s",
        "read",
        "-i",
        "rna_R1",
        "--subregion-type",
        "RGN:partition:cell",
        "-t",
        "seqkit",
        upgraded.to_str().unwrap(),
    ]);
    assert_eq!(String::from_utf8(seqkit.stdout).unwrap().trim(), "1:16");
}

#[test]
fn rust_cli_upgrade_legacy_versions_to_region_type_ontology() {
    let dir = unique_temp_dir("cli-region-type-legacy");

    let upgraded_02 = dir.join("legacy-02-upgraded.yaml");
    let source_02 = repo_root().join("tests/fixtures/legacy_0_2_missing_fields.yaml");
    run_cli(&[
        "upgrade",
        "-o",
        upgraded_02.to_str().unwrap(),
        source_02.to_str().unwrap(),
    ]);
    let legacy_02: Value =
        serde_yaml::from_str(&fs::read_to_string(&upgraded_02).unwrap()).unwrap();
    assert_eq!(legacy_02["seqspec_version"].as_str().unwrap(), "0.5.0");
    assert_eq!(
        legacy_02["sequence_spec"][0]["files"][0]["file_id"]
            .as_str()
            .unwrap(),
        "rna_R1"
    );
    assert_eq!(
        legacy_02["library_spec"][0]["regions"][1]["region_type"][0]
            .as_str()
            .unwrap(),
        "RGN:partition:cell"
    );

    let found_barcode = run_cli(&[
        "find",
        "-m",
        "rna",
        "-s",
        "region-type",
        "-i",
        "RGN:partition:cell",
        upgraded_02.to_str().unwrap(),
    ]);
    let found_barcode: Value = serde_yaml::from_slice(&found_barcode.stdout).unwrap();
    let barcode_ids = found_barcode
        .as_sequence()
        .unwrap()
        .iter()
        .map(|region| region["region_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(barcode_ids, vec!["barcode"]);

    let upgraded_03 = dir.join("legacy-03-upgraded.yaml");
    let source_03 = repo_root().join("tests/fixtures/legacy_0_3_scalar_protocols.yaml");
    run_cli(&[
        "upgrade",
        "-o",
        upgraded_03.to_str().unwrap(),
        source_03.to_str().unwrap(),
    ]);
    let legacy_03: Value =
        serde_yaml::from_str(&fs::read_to_string(&upgraded_03).unwrap()).unwrap();
    assert_eq!(legacy_03["seqspec_version"].as_str().unwrap(), "0.5.0");
    assert_eq!(
        legacy_03["sequence_protocol"][0]["protocol_id"]
            .as_str()
            .unwrap(),
        "NovaSeq"
    );
    assert_eq!(
        legacy_03["library_spec"][0]["regions"][1]["region_type"][0]
            .as_str()
            .unwrap(),
        "RGN:partition:molecule"
    );

    let found_umi = run_cli(&[
        "find",
        "-m",
        "rna",
        "-s",
        "region-type",
        "-i",
        "RGN:partition:molecule",
        upgraded_03.to_str().unwrap(),
    ]);
    let found_umi: Value = serde_yaml::from_slice(&found_umi.stdout).unwrap();
    let umi_ids = found_umi
        .as_sequence()
        .unwrap()
        .iter()
        .map(|region| region["region_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(umi_ids, vec!["umi"]);
}

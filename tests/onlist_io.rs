use flate2::{write::GzEncoder, Compression};
use seqspec::{onlist::Onlist, onlist_io, region::Region};
use std::io::Write;

fn region(kind: &str) -> Region {
    Region::new(
        "index".into(),
        kind.into(),
        "index".into(),
        "onlist".into(),
        "NNNN".into(),
        4,
        4,
        Some(Onlist::new(
            "list".into(),
            "list.txt".into(),
            "txt".into(),
            0,
            "list.txt".into(),
            "local".into(),
            String::new(),
        )),
        vec![],
    )
}

fn member(data: &[u8]) -> Vec<u8> {
    let mut writer = GzEncoder::new(Vec::new(), Compression::default());
    writer.write_all(data).unwrap();
    writer.finish().unwrap()
}

#[test]
fn verifies_stored_or_uncompressed_bytes_across_all_gzip_members() {
    let mut region = region("barcode");
    let bytes = [member(b"acgt\n"), member(b"TGCA\nacgt\n")].concat();
    region.onlist.as_mut().unwrap().md5 = format!("{:X}", md5::compute(&bytes));
    let loaded = onlist_io::read(&bytes[..], &region).unwrap();
    assert_eq!(loaded.entries, ["ACGT", "TGCA", "ACGT"]);
    assert_eq!(loaded.bytes, bytes);
    let err = onlist_io::read(&b"acgt\nTGCA\nacgt\n"[..], &region).unwrap_err();
    assert!(err.to_string().contains("onlist MD5 mismatch"));
    region.onlist.as_mut().unwrap().md5 = format!("{:x}", md5::compute(b"acgt\nTGCA\nacgt\n"));
    assert_eq!(
        onlist_io::read(&bytes[..], &region).unwrap().entries,
        loaded.entries
    );
    let changed = member(b"ACGT\nTGCA\nACGT\n");
    assert!(onlist_io::read(&changed[..], &region)
        .unwrap_err()
        .to_string()
        .contains("MD5 mismatch"));
    region.onlist.as_mut().unwrap().md5.clear();
    assert!(onlist_io::read(&bytes[..bytes.len() - 2], &region).is_err());
}

#[test]
fn same_reference_can_supply_different_index_columns_without_guessing_orientation() {
    let table = "# plate\nname,index(i7),index2(i5)\nS1,ACGT,GGTT\nS2,aaaa,TTCC\n";
    assert_eq!(
        onlist_io::parse_sequences(&region("index7"), table).unwrap(),
        ["ACGT", "AAAA"]
    );
    assert_eq!(
        onlist_io::parse_sequences(&region("index5"), table).unwrap(),
        ["GGTT", "TTCC"]
    );
    let table = "index(i7),index2_workflow_a(i5),index2_workflow_b(i5)\nACGT,GGTT,AACC\n";
    assert_eq!(
        onlist_io::parse_sequences(&region("index7"), table).unwrap(),
        ["ACGT"]
    );
    let err = onlist_io::parse_sequences(&region("index5"), table).unwrap_err();
    assert!(err
        .to_string()
        .contains("multiple candidate sequence columns"));
}

#[test]
fn invalid_rows_never_disappear_or_fall_back_to_another_column() {
    let barcode = region("barcode");
    for text in [
        "",
        "# comment\n",
        "ACGT\nACTN\n",
        "ACGT\nACGTG\n",
        "ACGT\tTGCA\n",
        "barcode,other\nNNNN,ACGT\n",
        "barcode,barcode\nACGT,ACGT\n",
        "id,barcode\n1,ACGT\n2,\n",
        "barcode\tother\nACGT\tCCCC\n\tTGCA\n",
        "id,barcode\n\"a,b\",TTTT\n",
    ] {
        assert!(
            onlist_io::parse_sequences(&barcode, text).is_err(),
            "{text:?}"
        );
    }
}

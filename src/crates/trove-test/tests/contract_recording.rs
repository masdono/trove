//! Needs Docker: `cargo test -p trove-test --test contract_recording --locked -- --ignored`

#[tokio::test]
#[ignore = "needs Docker"]
async fn the_committed_list_is_what_the_pinned_image_says() {
    let committed = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../contract/commands-7.2.17.json")).unwrap();
    let recorded = trove_test::oracle::record_commands().await.unwrap();
    assert!(committed == recorded, "commands-7.2.17.json differs from the recording; run `cargo run -p trove-test --bin record-contract`");
}

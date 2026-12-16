//! Every comparison case against the reference server. Needs Docker:
//! `cargo test -p trove-test --test cases --locked -- --ignored --nocapture`

use trove_cli::{Server, Settings};
use trove_test::compare::{run, PASSWORD};
use trove_test::oracle::Redis;

#[test]
#[ignore = "needs Docker"]
fn cases() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let start = |password: Option<&str>| {
        let data_directory = dir.path().join(if password.is_some() { "with" } else { "without" });
        let password_file = password.map(|password| {
            let file = dir.path().join("password");
            std::fs::write(&file, password).unwrap();
            file
        });
        let settings = Settings { bind_address: "127.0.0.1:0".parse().unwrap(), data_directory, password_file, ..Default::default() };
        let _inside = runtime.enter();
        (Server::start(settings).unwrap(), Redis::start(password))
    };
    let (open, closed) = (start(None), start(Some(PASSWORD)));

    let all = trove_test::cases::all();
    let mut failed = Vec::new();
    for (i, case) in all.iter().enumerate() {
        println!("{}/{} {}", i + 1, all.len(), case.name);
        let (trove, reference) = if case.password { &closed } else { &open };
        if let Err(error) = run(case, trove.port, reference.port) {
            println!("FAILED {error}\n");
            failed.push(case.name);
        }
    }
    for (trove, _) in [open, closed] {
        trove.stop();
        assert_eq!(runtime.block_on(trove.wait()), 0);
    }
    assert!(failed.is_empty(), "{} of {} cases failed: {failed:?}", failed.len(), all.len());
}

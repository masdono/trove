//! Settings, and what stops a start

use std::ffi::OsString;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use trove_cli::listener::fd_limit;
use trove_cli::{Flags, Server, Settings};

fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs.iter().map(|(name, value)| (name.into(), value.into())).collect()
}

/// Settings from a file with this text
fn load(dir: &Path, text: &str) -> Result<Settings, String> {
    let path = dir.join("trove.toml");
    std::fs::write(&path, text).unwrap();
    let flags = Flags { config: Some(path), ..Default::default() };
    Settings::load(&flags, std::iter::empty()).map_err(|e| format!("{e:#}"))
}

#[test]
fn bad_settings_are_named() {
    let dir = tempfile::tempdir().unwrap();
    for (text, key) in [
        ("[server]\nprobe_bind = '127.0.0.1:1'", "server.probe_bind"),
        ("nope = 1", "nope"),
        ("[old]", "old"),
        ("'limits.max_memory' = 1", "limits.max_memory: unknown"),
        ("[server]\ndata_directory = false", "server.data_directory"),
        ("[limits]\nmax_clients = 10.0", "limits.max_clients"),
        ("[limits]\nmax_memory = 'lots'", "limits.max_memory"),
        ("[limits]\nmax_memory = -1", "limits.max_memory"),
        ("[limits]\nmax_memory = 1.5", "limits.max_memory"),
        ("[limits]\nmax_clients = 0", "limits.max_clients"),
        ("[limits]\nmax_request_bytes = 65535", "limits.max_request_bytes"),
        ("[limits]\nmax_request_bytes = 1073741825", "limits.max_request_bytes"),
        ("[limits.max_memory]\na = 1", "limits.max_memory"),
        ("[server]\nbind_address = 'here'", "server.bind_address"),
        ("[server]\ndata_directory = ''", "server.data_directory"),
        ("[security]\nallow_unauthenticated = 'maybe'", "security.allow_unauthenticated"),
        ("[logging]\nlevel = 'loud'", "logging.level"),
        ("[server", "trove.toml"),
    ] {
        let error = load(dir.path(), text).unwrap_err();
        assert!(error.contains(key), "{text}: {error}");
    }
    let error = load(dir.path(), "[security]\npassword secret").unwrap_err();
    assert!(error.contains("line 2") && !error.contains("secret"), "{error}");
    let settings = load(dir.path(), "[limits]\nmax_request_bytes = 65536\nmax_memory = 7\n[logging]\nlevel = 'debug'").unwrap();
    assert_eq!((settings.max_request_bytes, settings.max_memory), (65536, 7));
    assert_eq!(settings.log_level.to_string(), "DEBUG");

    let missing = Flags { config: Some("/nowhere/trove.toml".into()), ..Default::default() };
    assert!(format!("{:#}", Settings::load(&missing, std::iter::empty()).unwrap_err()).contains("/nowhere/trove.toml"));
}

#[test]
fn password_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secret");
    let load = |path: &Path| load(dir.path(), &format!("[security]\npassword_file = '{}'", path.display()));
    let fails = |path: &Path| {
        let error = load(path).unwrap_err();
        assert!(error.contains(path.to_str().unwrap()) && !error.contains("pppp"), "{error}");
    };
    fails(&path);
    fails(dir.path());
    std::fs::write(&path, "pppp").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0)).unwrap();
    if std::fs::File::open(&path).is_err() {
        fails(&path); // Not as root, who may read everything
    }
    std::fs::remove_file(&path).unwrap();
    let long = "p".repeat(16 * 1024);
    for content in ["", "\n", "\r\n", &format!("{long}p"), &format!("{long}p\r\n"), &format!("{long}pp\n"), &long.repeat(9)] {
        std::fs::write(&path, content).unwrap();
        fails(&path);
    }

    let hash = |content: &[u8]| {
        std::fs::write(&path, content).unwrap();
        load(&path).unwrap().password_sha256().unwrap().unwrap()
    };
    let same = hash(b"pw");
    assert_eq!(hash(b"pw\n"), same);
    assert_eq!(hash(b"pw\r\n"), same);
    assert_ne!(hash(b"pw\n\n"), same);
    assert_ne!(hash(b"pw\r"), same);
    assert_eq!(hash(long.as_bytes()), hash(format!("{long}\r\n").as_bytes()));
    hash(b"\0\xff");
}

#[test]
fn debug_hides_the_password() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secret");
    std::fs::write(&file, "pw").unwrap();
    let settings = load(dir.path(), &format!("[security]\npassword_file = '{}'", file.display())).unwrap();
    let hash = settings.password_sha256().unwrap().unwrap();
    let text = format!("{settings:?} {settings:#?}").replace(char::is_whitespace, "");
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    let list = hash.map(|byte| byte.to_string()).join(",");
    assert!(text.contains("password_file"), "{text}");
    assert!(!text.contains(&list) && !text.to_lowercase().contains(&hex), "{text}");
}

/// `<(...)` of a shell is a pipe: its content can be read only once.
#[tokio::test(flavor = "multi_thread")]
async fn password_from_a_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = Command::new("echo").arg("pw").stdout(Stdio::piped()).spawn().unwrap();
    let pipe = format!("/proc/self/fd/{}", writer.stdout.as_ref().unwrap().as_raw_fd());
    let mut settings = load(dir.path(), &format!("[server]\nbind_address = '127.0.0.1:0'\n[security]\npassword_file = '{pipe}'")).unwrap();
    writer.wait().unwrap();
    settings.data_directory = dir.path().join("data");
    let server = Server::start(settings).unwrap();
    let mut client = TcpStream::connect(("127.0.0.1", server.port)).await.unwrap();
    client.write_all(b"GET a\r\nAUTH pw\r\nQUIT\r\n").await.unwrap();
    let mut replies = String::new();
    tokio::time::timeout(Duration::from_secs(10), client.read_to_string(&mut replies)).await.unwrap().unwrap();
    assert_eq!(replies, "-NOAUTH Authentication required.\r\n+OK\r\n+OK\r\n");
    server.stop();
    assert_eq!(server.wait().await, 0);
}

#[test]
fn later_sources_win() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("trove.toml");
    std::fs::write(&file, "[server]\nbind_address = '127.0.0.1:1'\ndata_directory = '/file'\n[limits]\nmax_clients = 1").unwrap();
    let from_env = env(&[("TROVE_SERVER__BIND_ADDRESS", "127.0.0.1:2"), ("TROVE_SERVER__DATA_DIRECTORY", "/env"), ("HOME", "/")]);
    let flags = Flags { config: Some(file), bind: Some("127.0.0.1:3".into()), ..Default::default() };
    let settings = Settings::load(&flags, from_env.into_iter()).unwrap();
    assert_eq!(settings.bind_address.port(), 3);
    assert_eq!(settings.data_directory, PathBuf::from("/env"));
    assert_eq!(settings.max_clients, 1);
    let flags = Flags { data_dir: Some("/flag".into()), ..Default::default() };
    let settings = Settings::load(&flags, env(&[("TROVE_SERVER__DATA_DIRECTORY", "/env")]).into_iter()).unwrap();
    assert_eq!(settings.data_directory, PathBuf::from("/flag"));
    assert_eq!(settings.bind_address.to_string(), "127.0.0.1:6379");
}

#[test]
fn environment_names() {
    let mut ignored = env(&[("TROVE_CLI_PASSWORD", "x"), ("TROVE_TEST_DATABASE_URL", "x")]);
    ignored.push(("TROVE_CLI_PASSWORD".into(), OsString::from_vec(vec![0xff])));
    Settings::load(&Flags::default(), ignored.into_iter()).unwrap();
    for name in ["TROVE_NOPE", "TROVE_LIMITS__MAX_CLIENTS"] {
        let value = OsString::from_vec(vec![0xff]);
        let error = Settings::load(&Flags::default(), [(name.into(), value)].into_iter()).unwrap_err();
        assert!(format!("{error:#}").contains(name), "{error:#}");
    }
    for name in ["TROVE_NOPE", "TROVE_server.data_directory", "TROVE_server__data_directory"] {
        let error = Settings::load(&Flags::default(), env(&[(name, "1")]).into_iter()).unwrap_err();
        assert!(format!("{error:#}").contains(name), "{error:#}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn open_to_others_only_on_purpose() {
    let dir = tempfile::tempdir().unwrap();
    let bind = "[server]\nbind_address = '0.0.0.0:0'\n";
    assert!(load(dir.path(), bind).unwrap_err().contains("allow_unauthenticated"));
    let password = dir.path().join("secret");
    std::fs::write(&password, "pw").unwrap();
    for security in ["allow_unauthenticated = true".to_string(), format!("password_file = '{}'", password.display())] {
        let mut settings = load(dir.path(), &format!("{bind}[security]\n{security}")).unwrap();
        settings.data_directory = dir.path().join("data");
        // The second start also shows that `wait` lets go of the journal.
        let server = Server::start(settings).unwrap();
        server.stop();
        assert_eq!(server.wait().await, 0);
    }
}

/// Every folder above the data is synced, which needs the permission to read it.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_cannot_be_read_is_named_once() {
    let dir = tempfile::tempdir().unwrap();
    let above = dir.path().join("above");
    std::fs::create_dir(&above).unwrap();
    std::fs::set_permissions(&above, std::fs::Permissions::from_mode(0o300)).unwrap();
    if std::fs::File::open(&above).is_ok() {
        return; // As root, who may read everything
    }
    let settings = Settings { bind_address: "127.0.0.1:0".parse().unwrap(), data_directory: above.join("data"), ..Default::default() };
    let error = format!("{:#}", Server::start(settings).err().unwrap());
    std::fs::set_permissions(&above, std::fs::Permissions::from_mode(0o700)).unwrap(); // So that it can be removed
    let end = format!("cannot sync folder {}: Permission denied (os error 13)", above.canonicalize().unwrap().display());
    assert!(error.ends_with(&end) && error.matches("Permission denied").count() == 1, "{error}");
}

#[test]
fn check_config_only_checks() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    // Taken, so that opening it would fail
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let run = |more: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_trove-server"))
            .args(["--bind", &taken.local_addr().unwrap().to_string(), "--data-dir", data.to_str().unwrap()])
            .args(more)
            .env_clear()
            .env("TROVE_LIMITS__MAX_CLIENTS", "10")
            .output()
            .unwrap()
    };
    assert_eq!(run(&["--check-config"]).status.code(), Some(0));
    assert!(!data.exists());
    let failed = run(&[]);
    assert_eq!(failed.status.code(), Some(1));
    let text = String::from_utf8(failed.stderr).unwrap();
    assert!(text.contains(&taken.local_addr().unwrap().to_string()) && text.lines().count() == 1, "{text}");
    std::fs::write(dir.path().join("bad.toml"), "[server").unwrap();
    let failed = run(&["--check-config", "--config", dir.path().join("bad.toml").to_str().unwrap()]);
    assert_eq!((failed.status.code(), String::from_utf8(failed.stderr).unwrap().lines().count()), (Some(1), 1));
}

#[test]
fn clients_that_fit_into_the_open_files() {
    assert_eq!(fd_limit(10_000, 3, 1024), Some(821));
    assert_eq!(fd_limit(10, 3, 100_000), Some(10));
    assert_eq!(fd_limit(10, 900, 1000), None);
    assert_eq!(fd_limit(10, 800, 1000), None);
}

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use super::*;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_ipc_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("copyr-ipc-test-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_string()).collect()
}

#[test]
fn parses_all_copyq_aligned_cli_subcommands_and_flags() {
    assert_eq!(parse_cli_args(&[]).expect("empty"), CliAction::RunDaemon);
    assert_eq!(
        parse_cli_args(&s(&["--version"])).expect("ver"),
        CliAction::PrintVersion
    );
    assert_eq!(
        parse_cli_args(&s(&["-h"])).expect("help"),
        CliAction::PrintHelp
    );

    let cases: &[(&[&str], IpcRequest, bool)] = &[
        (&["toggle"], IpcRequest::Toggle, false),
        (&["show"], IpcRequest::Show, false),
        (&["hide"], IpcRequest::Hide, false),
        (&["show-at-cursor"], IpcRequest::ShowAtCursor, false),
        (&["menu", "--autostart"], IpcRequest::Menu, true),
        (
            &["screenshot"],
            IpcRequest::Screenshot { full_screen: false },
            false,
        ),
        (
            &["screenshot", "--full"],
            IpcRequest::Screenshot { full_screen: true },
            false,
        ),
        (&["next"], IpcRequest::CopyNext, false),
        (&["previous"], IpcRequest::CopyPrevious, false),
        (&["paste-next"], IpcRequest::PasteCopyNext, false),
        (&["paste-previous"], IpcRequest::PasteCopyPrevious, false),
        (&["paste-plain"], IpcRequest::PastePlain, false),
        (&["disable"], IpcRequest::DisableStoring, false),
        (&["enable"], IpcRequest::EnableStoring, false),
        (&["toggle-storing"], IpcRequest::ToggleStoring, false),
        (
            &["list", "--limit", "15"],
            IpcRequest::List { limit: 15 },
            false,
        ),
        (&["read", "3"], IpcRequest::Read { index: 3 }, false),
        (&["select", "2"], IpcRequest::Select { index: 2 }, false),
        (&["reload"], IpcRequest::ReloadConfig, false),
        (&["exit"], IpcRequest::Exit, false),
    ];

    for (argv, expected_req, expected_auto) in cases {
        assert_eq!(
            parse_cli_args(&s(argv)).unwrap_or_else(|e| panic!("args {argv:?}: {e}")),
            CliAction::SendRequest {
                request: expected_req.clone(),
                autostart: *expected_auto,
            }
        );
    }

    assert!(parse_cli_args(&s(&["unknown-cmd"])).is_err());
    assert!(parse_cli_args(&s(&["list", "--limit", "nan"])).is_err());
    assert!(parse_cli_args(&s(&["read", "bad"])).is_err());
}

#[test]
fn concurrent_instance_lock_allows_strictly_one_winner() {
    let dir = temp_ipc_dir("flock");
    let paths = ipc_paths_in_dir(&dir);

    // Plant a stale dead socket file to verify cleanup upon lock acquisition.
    fs::write(&paths.socket_path, b"stale").expect("write stale sock");

    let threads = 20usize;
    let barrier = Arc::new(Barrier::new(threads));
    let winners = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Barrier::new(2));

    let mut handles = Vec::new();
    for _ in 0..threads {
        let p = paths.clone();
        let b = Arc::clone(&barrier);
        let w = Arc::clone(&winners);
        let r = Arc::clone(&release);
        handles.push(thread::spawn(move || {
            b.wait();
            if let Some(_lock) = try_acquire_instance_lock(&p).expect("flock call") {
                w.fetch_add(1, Ordering::AcqRel);
                // Hold the lock until all peers have attempted acquisition.
                r.wait();
            }
        }));
    }

    // Give all 20 threads time to race, then let the sole winner release its lock.
    thread::sleep(Duration::from_millis(80));
    release.wait();
    for h in handles {
        h.join().expect("join racer");
    }

    assert_eq!(winners.load(Ordering::Acquire), 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unix_socket_server_client_roundtrip_latency_permissions_and_single_instance() {
    let dir = temp_ipc_dir("roundtrip");
    let paths = ipc_paths_in_dir(&dir);

    let (lock, server) = spawn_ipc_server(&paths, |req| match req {
        IpcRequest::Ping => IpcResponse::Ok {
            message: Some(String::from("pong")),
        },
        IpcRequest::List { limit } => IpcResponse::HistoryList {
            items: vec![HistorySummary {
                index: 1,
                id: 1,
                kind: String::from("image"),
                preview: format!("Screenshot limit={limit}"),
                pinned: true,
                source: String::from("screenshot"),
                width: Some(640),
                height: Some(480),
            }],
            storing_enabled: true,
        },
        IpcRequest::Read { index } => IpcResponse::ItemText {
            text: format!("item-{index}"),
        },
        _ => IpcResponse::Ok { message: None },
    })
    .expect("spawn server");

    // Socket must be owner-only 0600.
    let mode = fs::metadata(&paths.socket_path)
        .expect("sock meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    // Second server start must fail with AlreadyRunning.
    assert!(matches!(
        spawn_ipc_server(&paths, |_| IpcResponse::Ok { message: None }),
        Err(IpcError::AlreadyRunning)
    ));

    // Measure 10 sequential roundtrips: average RTT must be well under 5ms.
    let t0 = Instant::now();
    for _ in 0..10 {
        let resp = send_ipc_request(&paths.socket_path, &IpcRequest::Ping, DEFAULT_IPC_TIMEOUT)
            .expect("ping");
        assert_eq!(
            resp,
            IpcResponse::Ok {
                message: Some(String::from("pong"))
            }
        );
    }
    let avg_us = t0.elapsed().as_micros() / 10;
    assert!(avg_us < 5_000, "expected <5ms avg IPC RTT, got {avg_us}us");

    let list_resp = send_ipc_request(
        &paths.socket_path,
        &IpcRequest::List { limit: 5 },
        DEFAULT_IPC_TIMEOUT,
    )
    .expect("list");
    assert!(matches!(list_resp, IpcResponse::HistoryList { .. }));

    let read_resp = send_ipc_request(
        &paths.socket_path,
        &IpcRequest::Read { index: 2 },
        DEFAULT_IPC_TIMEOUT,
    )
    .expect("read");
    assert_eq!(
        read_resp,
        IpcResponse::ItemText {
            text: String::from("item-2")
        }
    );

    shutdown_ipc_server(server);
    drop(lock);

    assert!(matches!(
        send_ipc_request(&paths.socket_path, &IpcRequest::Ping, DEFAULT_IPC_TIMEOUT),
        Err(IpcError::NotRunning(_))
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parses_and_roundtrips_record_cli_and_video_ipc_messages() {
    assert_eq!(
        parse_cli_args(&s(&[
            "record",
            "--full",
            "--fps",
            "25",
            "--max-secs",
            "120",
            "--output",
            "/tmp/demo.mp4",
            "--no-cursor",
            "--autostart"
        ]))
        .expect("record full"),
        CliAction::SendRequest {
            request: IpcRequest::Record {
                full_screen: true,
                region: None,
                fps: Some(25),
                max_secs: Some(120),
                output_path: Some(String::from("/tmp/demo.mp4")),
                include_cursor: Some(false),
            },
            autostart: true,
        }
    );
    assert_eq!(
        parse_cli_args(&s(&["record", "-g", "100,80 640x480"])).expect("record region"),
        CliAction::SendRequest {
            request: IpcRequest::Record {
                full_screen: false,
                region: Some(String::from("100,80 640x480")),
                fps: None,
                max_secs: None,
                output_path: None,
                include_cursor: None,
            },
            autostart: false,
        }
    );
    assert_eq!(
        parse_cli_args(&s(&["record", "stop"])).expect("stop"),
        CliAction::SendRequest {
            request: IpcRequest::RecordStop,
            autostart: false,
        }
    );
    assert_eq!(
        parse_cli_args(&s(&["record", "cancel"])).expect("cancel"),
        CliAction::SendRequest {
            request: IpcRequest::RecordCancel,
            autostart: false,
        }
    );
    assert_eq!(
        parse_cli_args(&s(&["record", "status"])).expect("status"),
        CliAction::SendRequest {
            request: IpcRequest::RecordStatus,
            autostart: false,
        }
    );
    assert!(parse_cli_args(&s(&["record", "badsub"])).is_err());
    assert!(parse_cli_args(&s(&["record", "--fps", "abc"])).is_err());
    assert!(parse_cli_args(&s(&["record", "--max-secs", "xyz"])).is_err());

    let resp = IpcResponse::ItemVideo {
        width: 1280,
        height: 720,
        duration_ms: 4200,
        fps: 30,
        frame_count: 126,
        byte_len: 512_000,
        content_hash: String::from("abcdef"),
        file_path: String::from("/home/m/Videos/clip.mp4"),
    };
    let line = encode_ndjson_line(&resp).expect("encode");
    let decoded: IpcResponse = decode_ndjson_line(&line).expect("decode");
    assert_eq!(decoded, resp);

    let st = IpcResponse::RecordStatus {
        active: true,
        width: 1280,
        height: 720,
        elapsed_ms: 1500,
        frame_count: 45,
        output_path: Some(String::from("/home/m/Videos/live.mp4")),
    };
    let st_line = encode_ndjson_line(&st).expect("encode status");
    assert_eq!(decode_ndjson_line::<IpcResponse>(&st_line).unwrap(), st);
    assert!(cli_help_text().contains("record"));
}

#[test]
fn slow_ipc_request_does_not_block_concurrent_ping_or_shutdown() {
    let dir = temp_ipc_dir("concurrent");
    let paths = ipc_paths_in_dir(&dir);
    let entered = Arc::new(Barrier::new(2));
    let entered_srv = Arc::clone(&entered);

    let (lock, server) = spawn_ipc_server(&paths, move |req| match req {
        IpcRequest::Screenshot { .. } => {
            entered_srv.wait();
            thread::sleep(Duration::from_millis(220));
            IpcResponse::Ok {
                message: Some(String::from("slow-done")),
            }
        }
        IpcRequest::Ping => IpcResponse::Ok {
            message: Some(String::from("pong")),
        },
        _ => IpcResponse::Ok { message: None },
    })
    .expect("spawn server");

    let sock_slow = paths.socket_path.clone();
    let slow_join = thread::spawn(move || {
        send_ipc_request(
            &sock_slow,
            &IpcRequest::Screenshot { full_screen: false },
            Duration::from_secs(2),
        )
    });

    entered.wait();
    let t0 = Instant::now();
    let ping = send_ipc_request(&paths.socket_path, &IpcRequest::Ping, DEFAULT_IPC_TIMEOUT)
        .expect("concurrent ping");
    let ping_ms = t0.elapsed().as_millis();
    assert_eq!(
        ping,
        IpcResponse::Ok {
            message: Some(String::from("pong"))
        }
    );
    assert!(
        ping_ms < 120,
        "concurrent ping was blocked by slow request ({ping_ms}ms)"
    );

    let slow_resp = slow_join.join().expect("join slow").expect("slow ok");
    assert_eq!(
        slow_resp,
        IpcResponse::Ok {
            message: Some(String::from("slow-done"))
        }
    );

    shutdown_ipc_server(server);
    drop(lock);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn oversized_ipc_response_returns_error_and_runtime_dir_is_0700() {
    let dir = temp_ipc_dir("oversize-priv");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("chmod 755");
    let paths = ipc_paths_in_dir(&dir);
    let (lock, server) = spawn_ipc_server(&paths, |_| IpcResponse::ItemText {
        text: "x".repeat(MAX_IPC_LINE_BYTES + 64),
    })
    .expect("spawn");
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&paths.lock_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let resp = send_ipc_request(
        &paths.socket_path,
        &IpcRequest::Read { index: 0 },
        DEFAULT_IPC_TIMEOUT,
    )
    .expect("structured error instead of EOF");
    assert!(matches!(resp, IpcResponse::Error { ref code, .. } if code == "response_too_large"));
    shutdown_ipc_server(server);
    drop(lock);
    let _ = fs::remove_dir_all(&dir);
}
